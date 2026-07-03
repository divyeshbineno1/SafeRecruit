//! P4 extraction-run persistence against a real pgvector via testcontainers (Docker-gated, like the
//! P2 suite). Proves: idempotent re-extraction with a NULL model_version (the COALESCE'd drift_key,
//! NOT a bare NULL-containing UNIQUE, dedupes reasoning-model runs), a schema bump re-triggers
//! extraction, run/span columns persist, and tenant isolation holds.

use std::sync::Arc;
use std::time::Duration;

use application::{ExtractionRepo, ExtractionRunRecord, RunDatum};
use domain::value::datum::ValidInterval;
use domain::{
    Clock, Datum, DatumId, DatumValue, DriftProvenance, ExtractionRunId, Field, IdGenerator,
    PersonId, Sha256Digest, SourceSpan, SpanVerdict, SubjectRef, TenantId,
};
use out_persistence::{PostgresExtractionRepo, connect};
use sqlx::Row;
use sqlx::postgres::{PgPool, PgPoolOptions};
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, GenericImage, ImageExt};
use testkit::{SeqIdGenerator, TestClock, sample_drift, sample_provenance, sha256_digest};
use time::macros::datetime;

fn clock() -> Arc<dyn Clock> {
    Arc::new(TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC)))
}
fn ids() -> Arc<dyn IdGenerator> {
    Arc::new(SeqIdGenerator::starting_at(1_577_836_800_000, 0))
}

async fn fresh_db() -> (ContainerAsync<GenericImage>, String) {
    let container = GenericImage::new("pgvector/pgvector", "pg16")
        .with_wait_for(WaitFor::message_on_stderr(
            "database system is ready to accept connections",
        ))
        .with_exposed_port(5432.tcp())
        .with_env_var("POSTGRES_USER", "saferecruit")
        .with_env_var("POSTGRES_PASSWORD", "saferecruit")
        .with_env_var("POSTGRES_DB", "saferecruit")
        .start()
        .await
        .expect("start pgvector");
    let port = container
        .get_host_port_ipv4(5432.tcp())
        .await
        .expect("host port");
    let url = format!("postgres://saferecruit:saferecruit@127.0.0.1:{port}/saferecruit");
    let pool = connect_retry(&url).await;
    sqlx::migrate!("../../../migrations")
        .run(&pool)
        .await
        .expect("migrate");
    (container, url)
}

async fn connect_retry(url: &str) -> PgPool {
    for _ in 0..40 {
        if let Ok(pool) = PgPoolOptions::new().max_connections(4).connect(url).await {
            return pool;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("postgres never became ready");
}

fn run_datum(tenant: TenantId, id: u128, value: &str) -> RunDatum {
    let span = SourceSpan::new(0, value.len(), value).unwrap();
    let mut prov = sample_provenance();
    prov.extractor.name = "llm.pass_a".to_string();
    RunDatum {
        datum: Datum {
            id: DatumId(uuid::Uuid::from_u128(id)),
            tenant,
            subject: SubjectRef::Person(PersonId(uuid::Uuid::from_u128(0x5001))),
            field: Field::Skill,
            value: DatumValue::Text(value.to_string()),
            polarity: domain::Polarity::Asserted,
            confidence: domain::Confidence::clamp(0.9),
            provenance: prov,
            source_span: Some(span),
            valid_time: ValidInterval {
                from: domain::Timestamp::new(datetime!(2020-01-01 0:00 UTC)),
                to: None,
            },
        },
        verdict: SpanVerdict::Exact,
    }
}

fn record(run_id: u128, drift: DriftProvenance) -> ExtractionRunRecord {
    ExtractionRunRecord {
        run_id: ExtractionRunId(uuid::Uuid::from_u128(run_id)),
        raw_sha256: sha256_digest(b"raw"),
        full_text_sha256: sha256_digest(b"full-text"),
        drift,
        coverage: domain::Coverage {
            chars_total: 100,
            chars_mapped: 80,
            self_reported_complete: false,
        },
        stopped: None,
        provenance: sample_provenance(),
    }
}

/// A reasoning-model drift (model_version = None) so the COALESCE'd drift_key is exercised.
fn reasoning_drift() -> DriftProvenance {
    DriftProvenance {
        model_version: None,
        system_fingerprint: None,
        ..sample_drift()
    }
}

#[tokio::test]
async fn idempotent_reextraction_with_null_model_version() {
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let repo = PostgresExtractionRepo::new(pool.clone(), clock(), ids());
    let t = TenantId(uuid::Uuid::from_u128(0xA));

    let datums = [run_datum(t, 0xD1, "rust")];
    let first = repo
        .persist_extraction(t, &record(0x100, reasoning_drift()), &datums, &[], &[])
        .await
        .expect("first persist");
    assert!(first.inserted, "first run inserts");

    // Re-run with an IDENTICAL drift key (still NULL model_version) -> idempotent, same run id.
    let second = repo
        .persist_extraction(t, &record(0x200, reasoning_drift()), &datums, &[], &[])
        .await
        .expect("second persist");
    assert!(!second.inserted, "identical drift key must NOT re-insert");
    assert_eq!(second.run_id, first.run_id, "returns the existing run id");

    // Exactly one extraction_run row (a bare NULL-model_version UNIQUE would have duplicated it).
    assert_eq!(
        run_count(&pool, t).await,
        1,
        "COALESCE'd drift_key dedupes the reasoning-model run"
    );
}

#[tokio::test]
async fn schema_bump_re_triggers_extraction() {
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let repo = PostgresExtractionRepo::new(pool.clone(), clock(), ids());
    let t = TenantId(uuid::Uuid::from_u128(0xB));

    repo.persist_extraction(
        t,
        &record(0x100, reasoning_drift()),
        &[run_datum(t, 0xD2A, "rust")],
        &[],
        &[],
    )
    .await
    .unwrap();
    // Bump the schema hash -> a DIFFERENT drift key -> a new run (never silently deduped). A real
    // re-extraction mints fresh datum ids, so the new run's assertion does not collide with the old.
    let mut bumped = reasoning_drift();
    bumped.schema_sha256 = Sha256Digest::from_bytes([0x99; 32]);
    let out = repo
        .persist_extraction(
            t,
            &record(0x200, bumped),
            &[run_datum(t, 0xD2B, "rust")],
            &[],
            &[],
        )
        .await
        .unwrap();
    assert!(out.inserted, "a schema bump must re-extract");
    assert_eq!(
        run_count(&pool, t).await,
        2,
        "two distinct runs after the schema bump"
    );
}

#[tokio::test]
async fn persists_run_span_and_residual_columns() {
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let repo = PostgresExtractionRepo::new(pool.clone(), clock(), ids());
    let t = TenantId(uuid::Uuid::from_u128(0xC));
    let datums = [run_datum(t, 0xD3, "rust")];
    let residual = [domain::Residual::new(
        SourceSpan::new(10, 20, "0123456789").unwrap(),
    )];

    let out = repo
        .persist_extraction(
            t,
            &record(0x100, reasoning_drift()),
            &datums,
            &[],
            &residual,
        )
        .await
        .unwrap();

    let mut conn = tenant_conn(&pool, t).await;
    let row = sqlx::query(
        "SELECT run_id, source_span_json, span_verdict FROM assertion WHERE tenant_id = $1 AND run_id IS NOT NULL",
    )
    .bind(t.0)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    let run_id: uuid::Uuid = row.get("run_id");
    assert_eq!(run_id, out.run_id.0, "datum joined to its run");
    assert_eq!(row.get::<String, _>("span_verdict"), "exact");
    assert!(
        row.get::<Option<serde_json::Value>, _>("source_span_json")
            .is_some()
    );

    let residual_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM residual_span WHERE tenant_id = $1 AND run_id = $2",
    )
    .bind(t.0)
    .bind(out.run_id.0)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(residual_count, 1, "residual span persisted");
}

#[tokio::test]
async fn tenant_isolation_hides_other_tenant_runs() {
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let repo = PostgresExtractionRepo::new(pool.clone(), clock(), ids());
    let a = TenantId(uuid::Uuid::from_u128(0xAA));
    let b = TenantId(uuid::Uuid::from_u128(0xBB));
    let datums = [run_datum(a, 0xD4, "rust")];
    repo.persist_extraction(a, &record(0x100, reasoning_drift()), &datums, &[], &[])
        .await
        .unwrap();

    // A tenant-B-scoped query returns none of tenant A's runs (data is correctly tenant-tagged; the
    // app.tenant GUC is set on the same connection so RLS also filters where the role is non-super).
    assert_eq!(
        run_count(&pool, b).await,
        0,
        "tenant B cannot see tenant A's runs"
    );
    assert_eq!(run_count(&pool, a).await, 1, "tenant A sees its own run");
}

/// Acquire a single pooled connection with `app.tenant` bound (RLS defense-in-depth), so a query on
/// it filters by tenant even if RLS is bypassed by a superuser test role.
async fn tenant_conn(
    pool: &PgPool,
    tenant: TenantId,
) -> sqlx::pool::PoolConnection<sqlx::Postgres> {
    let mut conn = pool.acquire().await.expect("acquire");
    sqlx::query("SELECT set_config('app.tenant', $1, false)")
        .bind(tenant.0.to_string())
        .execute(&mut *conn)
        .await
        .expect("set app.tenant");
    conn
}

/// Count a tenant's extraction runs on a tenant-bound connection (belt: explicit predicate + GUC).
async fn run_count(pool: &PgPool, tenant: TenantId) -> i64 {
    let mut conn = tenant_conn(pool, tenant).await;
    sqlx::query_scalar("SELECT count(*) FROM extraction_run WHERE tenant_id = $1")
        .bind(tenant.0)
        .fetch_one(&mut *conn)
        .await
        .expect("count")
}

/// Count a tenant's assertion rows joined to an extraction run.
async fn run_assertion_count(pool: &PgPool, tenant: TenantId) -> i64 {
    let mut conn = tenant_conn(pool, tenant).await;
    sqlx::query_scalar("SELECT count(*) FROM assertion WHERE tenant_id = $1 AND run_id IS NOT NULL")
        .bind(tenant.0)
        .fetch_one(&mut *conn)
        .await
        .expect("count")
}

/// P6-E: `run_only` records the extraction_run provenance row but writes NO assertions — the live
/// scan materializer owns the per-(scan,node) person-graph write, so the content-idempotent run
/// must not double-write (or, on a re-scan, swallow) the graph.
#[tokio::test]
async fn run_only_records_the_run_but_writes_no_assertions() {
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let repo = PostgresExtractionRepo::run_only(pool.clone(), clock(), ids());
    let t = TenantId(uuid::Uuid::from_u128(0xE1));

    let datums = [run_datum(t, 0xD1, "rust")];
    let out = repo
        .persist_extraction(t, &record(0x100, reasoning_drift()), &datums, &[], &[])
        .await
        .expect("persist");
    assert!(out.inserted, "the run ledger row is recorded");
    assert_eq!(run_count(&pool, t).await, 1, "one run row");
    assert_eq!(
        run_assertion_count(&pool, t).await,
        0,
        "run_only writes NO assertions (the scan owns the graph write)"
    );
}

/// P6-E fix (H): a concurrent scan persisting the IDENTICAL run (same drift key) must not hard-error
/// on the UNIQUE constraint — `ON CONFLICT DO NOTHING` + re-read yields `inserted:false`, idempotent
/// under concurrency. Two overlapping transactions race the same drift key here.
#[tokio::test]
async fn concurrent_identical_runs_do_not_error_on_the_unique_constraint() {
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let repo = std::sync::Arc::new(PostgresExtractionRepo::run_only(
        pool.clone(),
        clock(),
        ids(),
    ));
    let t = TenantId(uuid::Uuid::from_u128(0xE2));

    // Two futures persisting the same drift key concurrently.
    let (r1, r2) = tokio::join!(
        {
            let repo = repo.clone();
            async move {
                repo.persist_extraction(t, &record(0x100, reasoning_drift()), &[], &[], &[])
                    .await
            }
        },
        {
            let repo = repo.clone();
            async move {
                repo.persist_extraction(t, &record(0x200, reasoning_drift()), &[], &[], &[])
                    .await
            }
        },
    );
    let o1 = r1.expect("first persist did not error");
    let o2 = r2.expect("second persist did not error (race must not violate UNIQUE)");
    assert_ne!(
        o1.inserted, o2.inserted,
        "exactly one insert wins; the other is idempotent inserted:false"
    );
    assert_eq!(
        o1.run_id, o2.run_id,
        "both resolve to the one winning run id"
    );
    assert_eq!(
        run_count(&pool, t).await,
        1,
        "a single run row survives the race"
    );
}

// Silence the unused `connect` import when the file is only compile-checked without Docker.
#[allow(dead_code)]
fn _uses_connect() {
    let _ = connect;
}
