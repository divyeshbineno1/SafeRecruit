//! `PostgresExtractionRepo` — the P4 idempotent extraction-run persistence, in the SAME crate as
//! `PostgresPersonGraphRepo` so it reuses its transactional helpers (`set_tenant`, `insert_source`,
//! `rebuild_slice`/`rebuild_edge`). One run = one `source` row + one `extraction_run` row + N span-
//! grounded `assertion` rows (run_id/source_span_json/span_verdict) + M `residual_span` rows, all in
//! one transaction. The `drift_key` (idempotency key) is computed HERE (sha256, COALESCE'ing a NULL
//! model_version to a sentinel), so a re-run with an identical key writes nothing and returns the
//! existing run id.

use std::collections::BTreeSet;
use std::sync::Arc;

use application::{
    ExtractionRepo, ExtractionRunRecord, PersistOutcome, RepoError, RunDatum, RunEdge,
};
use async_trait::async_trait;
use domain::{
    Clock, Datum, IdGenerator, ReasoningEffort, Residual, SpanVerdict, TenantId, Verbosity,
};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::error::{map_json, map_sqlx};
use crate::mapping::{
    capture_method_str, edge_subject_id, object_kind_str, polarity_str, predicate_of_field,
    relation_str, subject_parts,
};
use crate::repo::{insert_source, rebuild_edge, rebuild_slice, set_tenant};

/// The Postgres extraction-run repository.
pub struct PostgresExtractionRepo {
    pool: PgPool,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGenerator>,
    /// Whether `persist_extraction` also writes the run's assertions/edges into the person-graph.
    /// `true` for the P4 enrichment pipeline (the run is the graph write). `false` (`run_only`) for
    /// the P6 live scan path, where the SCAN owns the person-graph write per (scan, node) — the run
    /// row stays a content-idempotent provenance ledger, decoupled from the scan-contextual graph.
    write_assertions: bool,
}

impl PostgresExtractionRepo {
    /// Wire the repo over a connected pool + the determinism seams (writes assertions — the P4 mode).
    #[must_use]
    pub fn new(pool: PgPool, clock: Arc<dyn Clock>, ids: Arc<dyn IdGenerator>) -> Self {
        Self {
            pool,
            clock,
            ids,
            write_assertions: true,
        }
    }

    /// A run-ledger-only repo: records the `extraction_run` provenance row (content-idempotent) but
    /// writes NO assertions/edges — the P6 live-scan materializer owns the per-(scan,node) graph
    /// write, so it must not be swallowed by the run's content idempotency.
    #[must_use]
    pub fn run_only(pool: PgPool, clock: Arc<dyn Clock>, ids: Arc<dyn IdGenerator>) -> Self {
        Self {
            pool,
            clock,
            ids,
            write_assertions: false,
        }
    }
}

#[async_trait]
impl ExtractionRepo for PostgresExtractionRepo {
    async fn persist_extraction(
        &self,
        tenant: TenantId,
        run: &ExtractionRunRecord,
        datums: &[RunDatum],
        edges: &[RunEdge],
        residual: &[Residual],
    ) -> Result<PersistOutcome, RepoError> {
        let now = self.clock.now();
        let drift_key = compute_drift_key(run);

        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;

        // Idempotency: if the drift_key already exists, write nothing (a rolled-back orphan source on
        // a concurrent race is harmless — the UNIQUE(tenant_id, drift_key) constraint is the backstop).
        let existing: Option<Uuid> = sqlx::query_scalar(
            "SELECT run_id FROM extraction_run WHERE tenant_id = $1 AND drift_key = $2",
        )
        .bind(tenant.0)
        .bind(&drift_key)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        if let Some(run_id) = existing {
            tx.commit().await.map_err(map_sqlx)?;
            return Ok(PersistOutcome {
                run_id: domain::ExtractionRunId(run_id),
                inserted: false,
            });
        }

        // One source row per run; the run + all its datums reference it.
        let source_id = self.ids.next_id();
        insert_source(&mut tx, tenant, source_id, &run.provenance, now).await?;
        // Concurrency-safe: `ON CONFLICT (tenant_id, drift_key) DO NOTHING` closes the race window
        // between the SELECT above and this INSERT — a concurrent scan persisting the identical run
        // no longer hard-errors on the UNIQUE constraint. 0 rows == we lost the race; re-read the
        // winner's id and return `inserted:false` (the orphaned source row is harmless).
        let inserted_run = insert_run(&mut tx, tenant, run, source_id, &drift_key, now).await?;
        if inserted_run == 0 {
            let winner: Uuid = sqlx::query_scalar(
                "SELECT run_id FROM extraction_run WHERE tenant_id = $1 AND drift_key = $2",
            )
            .bind(tenant.0)
            .bind(&drift_key)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
            tx.commit().await.map_err(map_sqlx)?;
            return Ok(PersistOutcome {
                run_id: domain::ExtractionRunId(winner),
                inserted: false,
            });
        }

        // Assertion/edge/residual writes + survivorship are the P4 graph-write path. In `run_only`
        // mode the SCAN owns the person-graph write per (scan, node), so we record ONLY the run
        // ledger row above and skip these — the content-idempotent run must never swallow a
        // scan-contextual graph write (P6-E).
        if self.write_assertions {
            for rd in datums {
                insert_run_datum(&mut tx, tenant, run.run_id.0, source_id, rd, now).await?;
            }
            for re in edges {
                insert_run_edge(&mut tx, tenant, run.run_id.0, source_id, re, now).await?;
            }
            for (ordinal, r) in residual.iter().enumerate() {
                insert_residual(&mut tx, tenant, run.run_id.0, ordinal as i32, r).await?;
            }

            // Recompute survivorship for each affected datum slice + edge group, deduped.
            let mut seen_slices: BTreeSet<(&'static str, Uuid, String)> = BTreeSet::new();
            for rd in datums {
                let pred = predicate_of_field(&rd.datum.field);
                let (sk, sid) = subject_parts(rd.datum.subject);
                if seen_slices.insert((sk, sid, pred.clone())) {
                    rebuild_slice(&mut tx, tenant, rd.datum.subject, &pred).await?;
                }
            }
            let mut seen_edges: BTreeSet<Uuid> = BTreeSet::new();
            for re in edges {
                let eid = edge_subject_id(tenant, &re.edge);
                if seen_edges.insert(eid) {
                    rebuild_edge(&mut tx, tenant, eid).await?;
                }
            }
        }

        tx.commit().await.map_err(map_sqlx)?;
        Ok(PersistOutcome {
            run_id: run.run_id,
            inserted: true,
        })
    }
}

/// The COALESCE'd drift key: sha256(raw || full_text || prompt || schema || model_version-or-sentinel).
/// A `None` model_version folds to `<none>` BEFORE hashing so reasoning-model runs dedupe under a
/// plain UNIQUE (Postgres would treat a NULL model_version column as DISTINCT).
fn compute_drift_key(run: &ExtractionRunRecord) -> Vec<u8> {
    let mut h = Sha256::new();
    h.update(run.raw_sha256.as_bytes());
    h.update(run.full_text_sha256.as_bytes());
    h.update(run.drift.prompt_sha256.as_bytes());
    h.update(run.drift.schema_sha256.as_bytes());
    h.update(
        run.drift
            .model_version
            .as_deref()
            .unwrap_or("<none>")
            .as_bytes(),
    );
    h.finalize().to_vec()
}

fn reasoning_effort_str(e: ReasoningEffort) -> &'static str {
    match e {
        ReasoningEffort::Low => "low",
        ReasoningEffort::Medium => "medium",
        ReasoningEffort::High => "high",
    }
}

fn verbosity_str(v: Verbosity) -> &'static str {
    match v {
        Verbosity::Low => "low",
        Verbosity::Medium => "medium",
        Verbosity::High => "high",
    }
}

/// The `span_verdict` column value: `unverified` when there is no span, else map the byte-verify
/// verdict (a clean fuzzy vs a penalized fuzzy is distinguished by edit distance).
fn span_verdict_str(datum: &Datum, verdict: SpanVerdict) -> &'static str {
    if datum.source_span.is_none() {
        return "unverified";
    }
    match verdict {
        SpanVerdict::Exact => "exact",
        SpanVerdict::Fuzzy { distance: 0 } => "fuzzy",
        SpanVerdict::Fuzzy { .. } => "penalized",
        SpanVerdict::NotFound => "unverified",
    }
}

/// Insert the run ledger row idempotently. Returns rows affected: 1 == inserted, 0 == a concurrent
/// scan already persisted the identical (tenant, drift_key) run (the caller re-reads the winner).
async fn insert_run(
    conn: &mut PgConnection,
    tenant: TenantId,
    run: &ExtractionRunRecord,
    source_id: Uuid,
    drift_key: &[u8],
    now: time::OffsetDateTime,
) -> Result<u64, RepoError> {
    let stopped = run
        .stopped
        .as_ref()
        .map(serde_json::to_value)
        .transpose()
        .map_err(map_json)?;
    let res = sqlx::query(
        "INSERT INTO extraction_run(run_id, tenant_id, source_id, raw_sha256, full_text_sha256, model, \
            model_version, system_fingerprint, prompt_id, prompt_sha256, schema_version, schema_sha256, \
            api_version, deployment, reasoning_effort, verbosity, chars_total, chars_mapped, \
            self_reported_complete, coverage_ratio, stopped_reason, drift_key, created_tx) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23) \
         ON CONFLICT (tenant_id, drift_key) DO NOTHING",
    )
    .bind(run.run_id.0)
    .bind(tenant.0)
    .bind(source_id)
    .bind(run.raw_sha256.as_bytes().as_slice())
    .bind(run.full_text_sha256.as_bytes().as_slice())
    .bind(&run.drift.model)
    .bind(&run.drift.model_version)
    .bind(&run.drift.system_fingerprint)
    .bind(&run.drift.prompt_id.0)
    .bind(run.drift.prompt_sha256.as_bytes().as_slice())
    .bind(&run.drift.schema_version.0)
    .bind(run.drift.schema_sha256.as_bytes().as_slice())
    .bind(&run.drift.api_version)
    .bind(&run.drift.deployment)
    .bind(reasoning_effort_str(run.drift.reasoning_effort))
    .bind(verbosity_str(run.drift.verbosity))
    .bind(run.coverage.chars_total as i64)
    .bind(run.coverage.chars_mapped as i64)
    .bind(run.coverage.self_reported_complete)
    .bind(run.coverage.ratio())
    .bind(stopped)
    .bind(drift_key)
    .bind(now)
    .execute(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(res.rows_affected())
}

async fn insert_run_datum(
    conn: &mut PgConnection,
    tenant: TenantId,
    run_id: Uuid,
    source_id: Uuid,
    rd: &RunDatum,
    now: time::OffsetDateTime,
) -> Result<(), RepoError> {
    let datum = &rd.datum;
    let (sk, sid) = subject_parts(datum.subject);
    let predicate = predicate_of_field(&datum.field);
    let value_json = serde_json::to_value(&datum.value).map_err(map_json)?;
    let valid_to = datum.valid_time.to.map(domain::Timestamp::instant);
    let span_json = datum
        .source_span
        .as_ref()
        .map(serde_json::to_value)
        .transpose()
        .map_err(map_json)?;
    sqlx::query(
        "INSERT INTO assertion(assertion_id, tenant_id, subject_kind, subject_id, predicate, object_kind, \
            value_json, polarity, source_id, extractor, extractor_version, method, confidence, prov_confidence, \
            valid_from, valid_to, tx_from, run_id, source_span_json, span_verdict) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15, COALESCE($16::timestamptz,'infinity'::timestamptz), $17,$18,$19,$20)",
    )
    .bind(datum.id.0)
    .bind(tenant.0)
    .bind(sk)
    .bind(sid)
    .bind(&predicate)
    .bind(object_kind_str(&datum.value))
    .bind(&value_json)
    .bind(polarity_str(datum.polarity))
    .bind(source_id)
    .bind(&datum.provenance.extractor.name)
    .bind(datum.provenance.extractor.version.0.to_string())
    .bind(capture_method_str(datum.provenance.method))
    .bind(datum.confidence.value())
    .bind(datum.provenance.confidence.value())
    .bind(datum.valid_time.from.instant())
    .bind(valid_to)
    .bind(now)
    .bind(run_id)
    .bind(span_json)
    .bind(span_verdict_str(datum, rd.verdict))
    .execute(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

async fn insert_run_edge(
    conn: &mut PgConnection,
    tenant: TenantId,
    run_id: Uuid,
    source_id: Uuid,
    re: &RunEdge,
    now: time::OffsetDateTime,
) -> Result<(), RepoError> {
    let edge = &re.edge;
    let subject_id = edge_subject_id(tenant, edge);
    let relation = relation_str(&edge.relation);
    let value_json = serde_json::to_value(&edge.relation).map_err(map_json)?;
    let span_json = edge
        .source_span
        .as_ref()
        .map(serde_json::to_value)
        .transpose()
        .map_err(map_json)?;
    let verdict = span_verdict_edge(edge.source_span.is_some(), re.verdict);
    sqlx::query(
        "INSERT INTO assertion(assertion_id, tenant_id, subject_kind, subject_id, predicate, object_kind, \
            value_json, polarity, edge_src, edge_dst, relation, directed, source_id, extractor, extractor_version, \
            method, confidence, prov_confidence, valid_from, tx_from, run_id, source_span_json, span_verdict) \
         VALUES ($1,$2,'edge',$3,$4,'edge_target',$5,'asserted',$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20)",
    )
    .bind(edge.id.0)
    .bind(tenant.0)
    .bind(subject_id)
    .bind(&relation)
    .bind(&value_json)
    .bind(edge.src.0)
    .bind(edge.dst.0)
    .bind(&relation)
    .bind(edge.directed)
    .bind(source_id)
    .bind(&edge.provenance.extractor.name)
    .bind(edge.provenance.extractor.version.0.to_string())
    .bind(capture_method_str(edge.provenance.method))
    .bind(edge.confidence.value())
    .bind(edge.provenance.confidence.value())
    .bind(edge.valid_time.from.instant())
    .bind(now)
    .bind(run_id)
    .bind(span_json)
    .bind(verdict)
    .execute(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

fn span_verdict_edge(has_span: bool, verdict: SpanVerdict) -> &'static str {
    if !has_span {
        return "unverified";
    }
    match verdict {
        SpanVerdict::Exact => "exact",
        SpanVerdict::Fuzzy { distance: 0 } => "fuzzy",
        SpanVerdict::Fuzzy { .. } => "penalized",
        SpanVerdict::NotFound => "unverified",
    }
}

async fn insert_residual(
    conn: &mut PgConnection,
    tenant: TenantId,
    run_id: Uuid,
    ordinal: i32,
    r: &Residual,
) -> Result<(), RepoError> {
    sqlx::query(
        "INSERT INTO residual_span(run_id, tenant_id, ordinal, start_byte, end_byte, quote) \
         VALUES ($1,$2,$3,$4,$5,$6)",
    )
    .bind(run_id)
    .bind(tenant.0)
    .bind(ordinal)
    .bind(r.span.start as i64)
    .bind(r.span.end as i64)
    .bind(&r.span.quote)
    .execute(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}
