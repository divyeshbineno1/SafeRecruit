//! `PostgresFtsIndex` — the SearchIndex adapter over Postgres FTS (`tsvector`/`ts_rank_cd`) + pgvector
//! (`halfvec` HNSW). Every method opens a transaction that binds `app.tenant` (RLS) and filters
//! `WHERE tenant_id = $1` (belt + braces). Facets are an intersective constraint (OR-within-kind via
//! `= ANY($arr)`, AND-across-kinds, empty array = no constraint) applied in ONE tenant-scoped
//! statement. Vector search sets `hnsw.ef_search`/`iterative_scan` with `SET LOCAL` INSIDE the txn (a
//! SET LOCAL outside a txn is a silent no-op). Every sqlx error is ACL-flattened to
//! `SearchError::Backend(String)` — no infra type leaks inward. Runtime queries (no `.sqlx` cache),
//! validated by the testcontainers suite — the same documented departure as P2/P4.

use std::collections::BTreeMap;

use application::{
    CandidateId, DocFacet, FacetHit, HitRow, IndexState, LexicalHit, LexicalQuery, SearchDocument,
    SearchError, SearchIndex, StoredEmbedding, VectorHit,
};
use async_trait::async_trait;
use domain::{
    CanonicalPersonId, Confidence, DisplayName, EfSearch, Embedding, FacetFilter, FacetKind,
    FacetValue, Limit, PersonId, Provenance, Sha256Digest, TenantId, normalize_facet,
};
use pgvector::HalfVector;
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

/// The pinned embedding dimension (single (model, dimension) per index).
const DIM: usize = 3072;

/// The Postgres hybrid search index.
pub struct PostgresFtsIndex {
    pool: PgPool,
}

impl PostgresFtsIndex {
    /// Wire over a connected pool.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn be(e: sqlx::Error) -> SearchError {
    SearchError::Backend(e.to_string())
}

fn cpid(u: Uuid) -> CanonicalPersonId {
    CanonicalPersonId(PersonId(u))
}

/// The `(employer, university, skill)` normalized-value arrays for the intersective facet filter.
fn facet_arrays(f: &FacetFilter) -> (Vec<String>, Vec<String>, Vec<String>) {
    let map = |v: &[FacetValue]| v.iter().map(|x| x.as_str().to_string()).collect();
    (map(&f.employer), map(&f.university), map(&f.skill))
}

async fn set_tenant(conn: &mut PgConnection, tenant: TenantId) -> Result<(), SearchError> {
    sqlx::query("SELECT set_config('app.tenant', $1, true)")
        .bind(tenant.0.to_string())
        .execute(conn)
        .await
        .map_err(be)?;
    Ok(())
}

/// The facet WHERE fragment (bound as `$emp`/`$uni`/`$skill` at the given placeholder base). Empty
/// array => `= '{}'` => the OR short-circuits => that kind imposes no constraint.
fn facet_clause(emp: usize, uni: usize, skill: usize) -> String {
    format!(
        "AND (${emp}::text[] = '{{}}' OR canonical_person_id IN (SELECT canonical_person_id FROM search_facet WHERE tenant_id = $1 AND facet_kind = 'employer' AND value_normalized = ANY(${emp}))) \
         AND (${uni}::text[] = '{{}}' OR canonical_person_id IN (SELECT canonical_person_id FROM search_facet WHERE tenant_id = $1 AND facet_kind = 'university' AND value_normalized = ANY(${uni}))) \
         AND (${skill}::text[] = '{{}}' OR canonical_person_id IN (SELECT canonical_person_id FROM search_facet WHERE tenant_id = $1 AND facet_kind = 'skill' AND value_normalized = ANY(${skill})))"
    )
}

#[async_trait]
impl SearchIndex for PostgresFtsIndex {
    async fn lexical_search(
        &self,
        tenant: TenantId,
        q: &LexicalQuery,
        limit: Limit,
    ) -> Result<Vec<LexicalHit>, SearchError> {
        let (emp, uni, skill) = facet_arrays(&q.facets);
        let cap = (limit.get() + 1) as i64;
        let mut tx = self.pool.begin().await.map_err(be)?;
        set_tenant(&mut tx, tenant).await?;

        let rows = if let Some(text) = &q.text {
            // $1 tenant, $2 text, $3 limit, $4 emp, $5 uni, $6 skill
            let sql = format!(
                "SELECT canonical_person_id FROM search_document \
                 WHERE tenant_id = $1 AND tsv @@ websearch_to_tsquery('simple', $2) {clause} \
                 ORDER BY ts_rank_cd(tsv, websearch_to_tsquery('simple', $2)) DESC, canonical_person_id ASC \
                 LIMIT $3",
                clause = facet_clause(4, 5, 6)
            );
            sqlx::query(&sql)
                .bind(tenant.0)
                .bind(text.as_str())
                .bind(cap)
                .bind(&emp)
                .bind(&uni)
                .bind(&skill)
                .fetch_all(&mut *tx)
                .await
                .map_err(be)?
        } else {
            // No keyword: facet-constrained, deterministic id order. $1 tenant, $2 limit, $3-5 facets
            let sql = format!(
                "SELECT canonical_person_id FROM search_document \
                 WHERE tenant_id = $1 {clause} ORDER BY canonical_person_id ASC LIMIT $2",
                clause = facet_clause(3, 4, 5)
            );
            sqlx::query(&sql)
                .bind(tenant.0)
                .bind(cap)
                .bind(&emp)
                .bind(&uni)
                .bind(&skill)
                .fetch_all(&mut *tx)
                .await
                .map_err(be)?
        };
        tx.commit().await.map_err(be)?;

        Ok(rows
            .into_iter()
            .enumerate()
            .map(|(i, r)| LexicalHit {
                id: cpid(r.get("canonical_person_id")),
                rank: (i + 1) as u32,
            })
            .collect())
    }

    async fn vector_search(
        &self,
        tenant: TenantId,
        emb: &Embedding,
        limit: Limit,
        ef: EfSearch,
    ) -> Result<Vec<VectorHit>, SearchError> {
        let hv = HalfVector::from_f32_slice(emb.as_slice());
        let mut tx = self.pool.begin().await.map_err(be)?;
        set_tenant(&mut tx, tenant).await?;
        // SET LOCAL must share this txn/connection (a bare `ef` value cannot be a bind param).
        sqlx::query(&format!("SET LOCAL hnsw.ef_search = {}", ef.0))
            .execute(&mut *tx)
            .await
            .map_err(be)?;
        sqlx::query("SET LOCAL hnsw.iterative_scan = strict_order")
            .execute(&mut *tx)
            .await
            .map_err(be)?;
        let rows = sqlx::query(
            "SELECT canonical_person_id FROM search_embedding \
             WHERE tenant_id = $1 ORDER BY embedding <=> $2 LIMIT $3",
        )
        .bind(tenant.0)
        .bind(&hv)
        .bind((limit.get() + 1) as i64)
        .fetch_all(&mut *tx)
        .await
        .map_err(be)?;
        tx.commit().await.map_err(be)?;

        Ok(rows
            .into_iter()
            .enumerate()
            .map(|(i, r)| VectorHit {
                id: cpid(r.get("canonical_person_id")),
                rank: (i + 1) as u32,
            })
            .collect())
    }

    async fn facet_filter(
        &self,
        tenant: TenantId,
        f: &FacetFilter,
        limit: Limit,
    ) -> Result<Vec<CandidateId>, SearchError> {
        let (emp, uni, skill) = facet_arrays(f);
        let mut tx = self.pool.begin().await.map_err(be)?;
        set_tenant(&mut tx, tenant).await?;
        // Ordered (confidence DESC, id ASC) so a Facet-mode top-N is correct beyond the limit.
        let sql = format!(
            "SELECT d.canonical_person_id FROM search_document d \
             WHERE d.tenant_id = $1 {clause} \
             ORDER BY (SELECT MAX(confidence) FROM search_facet sf WHERE sf.tenant_id = $1 AND sf.canonical_person_id = d.canonical_person_id) DESC NULLS LAST, d.canonical_person_id ASC \
             LIMIT $2",
            clause = facet_clause(3, 4, 5)
        );
        let rows = sqlx::query(&sql)
            .bind(tenant.0)
            .bind((limit.get() + 1) as i64)
            .bind(&emp)
            .bind(&uni)
            .bind(&skill)
            .fetch_all(&mut *tx)
            .await
            .map_err(be)?;
        tx.commit().await.map_err(be)?;
        Ok(rows
            .into_iter()
            .map(|r| cpid(r.get("canonical_person_id")))
            .collect())
    }

    async fn facet_counts(
        &self,
        tenant: TenantId,
        base: &LexicalQuery,
    ) -> Result<BTreeMap<FacetKind, BTreeMap<FacetValue, u64>>, SearchError> {
        let (emp, uni, skill) = facet_arrays(&base.facets);
        let mut tx = self.pool.begin().await.map_err(be)?;
        set_tenant(&mut tx, tenant).await?;
        // COUNT(DISTINCT person) per (kind, value) over the base facet-candidate set.
        let sql = format!(
            "SELECT facet_kind, value_normalized, COUNT(DISTINCT canonical_person_id) AS cnt \
             FROM search_facet WHERE tenant_id = $1 AND canonical_person_id IN ( \
                SELECT canonical_person_id FROM search_document WHERE tenant_id = $1 {clause} \
             ) GROUP BY facet_kind, value_normalized",
            clause = facet_clause(2, 3, 4)
        );
        let rows = sqlx::query(&sql)
            .bind(tenant.0)
            .bind(&emp)
            .bind(&uni)
            .bind(&skill)
            .fetch_all(&mut *tx)
            .await
            .map_err(be)?;
        tx.commit().await.map_err(be)?;

        let mut out: BTreeMap<FacetKind, BTreeMap<FacetValue, u64>> = BTreeMap::new();
        for r in rows {
            let Some(kind) = parse_kind(&r.get::<String, _>("facet_kind")) else {
                continue;
            };
            let value = normalize_facet(&r.get::<String, _>("value_normalized"));
            let cnt = r.get::<i64, _>("cnt").max(0) as u64;
            out.entry(kind).or_default().insert(value, cnt);
        }
        Ok(out)
    }

    async fn upsert_document(&self, doc: &SearchDocument) -> Result<(), SearchError> {
        let mut tx = self.pool.begin().await.map_err(be)?;
        set_tenant(&mut tx, doc.tenant_id).await?;
        sqlx::query(
            "INSERT INTO search_document (tenant_id, canonical_person_id, display, body_text, tsv, golden_fingerprint, lang, is_stale, built_at) \
             VALUES ($1,$2,$3,$4, to_tsvector('simple', $4), $5, $6, false, $7) \
             ON CONFLICT (tenant_id, canonical_person_id) DO UPDATE SET \
                display = EXCLUDED.display, body_text = EXCLUDED.body_text, tsv = EXCLUDED.tsv, \
                golden_fingerprint = EXCLUDED.golden_fingerprint, lang = EXCLUDED.lang, \
                is_stale = false, built_at = EXCLUDED.built_at",
        )
        .bind(doc.tenant_id.0)
        .bind(doc.canonical_person_id.as_uuid())
        .bind(doc.display.as_ref().map(DisplayName::as_str))
        .bind(&doc.body_text)
        .bind(doc.golden_fingerprint.as_bytes().as_slice())
        .bind(&doc.lang)
        .bind(doc.built_at.instant())
        .execute(&mut *tx)
        .await
        .map_err(be)?;

        // Facets are fully rebuilt: delete then re-insert.
        sqlx::query("DELETE FROM search_facet WHERE tenant_id = $1 AND canonical_person_id = $2")
            .bind(doc.tenant_id.0)
            .bind(doc.canonical_person_id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(be)?;
        for f in &doc.facets {
            insert_facet(&mut tx, doc.tenant_id, doc.canonical_person_id, f).await?;
        }
        tx.commit().await.map_err(be)?;
        Ok(())
    }

    async fn upsert_embedding(&self, e: &StoredEmbedding) -> Result<(), SearchError> {
        if e.embedding.dimension() != DIM {
            return Err(SearchError::Backend(format!(
                "embedding dimension {} != pinned {DIM}",
                e.embedding.dimension()
            )));
        }
        let hv = HalfVector::from_f32_slice(e.embedding.as_slice());
        let mut tx = self.pool.begin().await.map_err(be)?;
        set_tenant(&mut tx, e.tenant_id).await?;
        sqlx::query(
            "INSERT INTO search_embedding (tenant_id, canonical_person_id, model, dimension, extractor_version, input_sha256, embedding, embedded_at) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8) \
             ON CONFLICT (tenant_id, canonical_person_id, model, dimension) DO UPDATE SET \
                extractor_version = EXCLUDED.extractor_version, input_sha256 = EXCLUDED.input_sha256, \
                embedding = EXCLUDED.embedding, embedded_at = EXCLUDED.embedded_at",
        )
        .bind(e.tenant_id.0)
        .bind(e.canonical_person_id.as_uuid())
        .bind(&e.model.0)
        .bind(e.dimension.0 as i32)
        .bind(&e.extractor_version.0)
        .bind(e.input_sha256.as_bytes().as_slice())
        .bind(&hv)
        .bind(e.embedded_at.instant())
        .execute(&mut *tx)
        .await
        .map_err(be)?;
        tx.commit().await.map_err(be)?;
        Ok(())
    }

    async fn index_state(
        &self,
        tenant: TenantId,
        id: CanonicalPersonId,
    ) -> Result<Option<IndexState>, SearchError> {
        let mut tx = self.pool.begin().await.map_err(be)?;
        set_tenant(&mut tx, tenant).await?;
        let doc = sqlx::query(
            "SELECT golden_fingerprint FROM search_document WHERE tenant_id = $1 AND canonical_person_id = $2",
        )
        .bind(tenant.0)
        .bind(id.as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(be)?;
        let Some(doc) = doc else {
            tx.commit().await.map_err(be)?;
            return Ok(None);
        };
        let emb = sqlx::query(
            "SELECT input_sha256 FROM search_embedding WHERE tenant_id = $1 AND canonical_person_id = $2 LIMIT 1",
        )
        .bind(tenant.0)
        .bind(id.as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(be)?;
        tx.commit().await.map_err(be)?;

        Ok(Some(IndexState {
            golden_fingerprint: digest(doc.get::<Vec<u8>, _>("golden_fingerprint"))?,
            embedding_input_sha: emb
                .map(|r| digest(r.get::<Vec<u8>, _>("input_sha256")))
                .transpose()?,
        }))
    }

    async fn mark_stale(&self, tenant: TenantId, id: CanonicalPersonId) -> Result<(), SearchError> {
        let mut tx = self.pool.begin().await.map_err(be)?;
        set_tenant(&mut tx, tenant).await?;
        sqlx::query("UPDATE search_document SET is_stale = true WHERE tenant_id = $1 AND canonical_person_id = $2")
            .bind(tenant.0)
            .bind(id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(be)?;
        tx.commit().await.map_err(be)?;
        Ok(())
    }

    async fn hydrate_hits(
        &self,
        tenant: TenantId,
        ids: &[CanonicalPersonId],
    ) -> Result<BTreeMap<CanonicalPersonId, HitRow>, SearchError> {
        let id_uuids: Vec<Uuid> = ids.iter().map(CanonicalPersonId::as_uuid).collect();
        let mut tx = self.pool.begin().await.map_err(be)?;
        set_tenant(&mut tx, tenant).await?;
        let rows = sqlx::query(
            "SELECT d.canonical_person_id, d.display, d.is_stale, \
                    f.facet_kind, f.value_normalized, f.value_display, f.confidence, f.redaction_flag, f.provenance \
             FROM search_document d \
             LEFT JOIN search_facet f ON f.tenant_id = d.tenant_id AND f.canonical_person_id = d.canonical_person_id \
             WHERE d.tenant_id = $1 AND d.canonical_person_id = ANY($2) \
             ORDER BY d.canonical_person_id, f.facet_kind, f.value_normalized, f.assertion_id",
        )
        .bind(tenant.0)
        .bind(&id_uuids)
        .fetch_all(&mut *tx)
        .await
        .map_err(be)?;
        tx.commit().await.map_err(be)?;

        // Group multi-row-per-person into HitRows.
        struct Acc {
            display: Option<DisplayName>,
            is_stale: bool,
            facets: BTreeMap<FacetKind, Vec<FacetHit>>,
            provenance: Vec<Provenance>,
            confidence: f64,
            has_facets: bool,
        }
        let mut acc: BTreeMap<Uuid, Acc> = BTreeMap::new();
        for r in rows {
            let pid: Uuid = r.get("canonical_person_id");
            let entry = acc.entry(pid).or_insert_with(|| Acc {
                display: r.get::<Option<String>, _>("display").map(DisplayName),
                is_stale: r.get("is_stale"),
                facets: BTreeMap::new(),
                provenance: Vec::new(),
                confidence: 0.0,
                has_facets: false,
            });
            let Some(kind_str) = r.get::<Option<String>, _>("facet_kind") else {
                continue; // a person with no facets (LEFT JOIN null row)
            };
            let Some(kind) = parse_kind(&kind_str) else {
                continue;
            };
            let conf: f64 = r.get("confidence");
            // Track "any facet seen" separately from the max: a facet whose confidence is exactly 0.0
            // is a real facet (its max is 0.0), NOT the no-facets case (which defaults to `certain`).
            entry.has_facets = true;
            entry.confidence = entry.confidence.max(conf);
            entry.facets.entry(kind).or_default().push(FacetHit {
                value: normalize_facet(&r.get::<String, _>("value_normalized")),
                display: r.get("value_display"),
                redaction_flag: r.get("redaction_flag"),
            });
            if let Ok(prov) = serde_json::from_value::<Provenance>(r.get("provenance")) {
                entry.provenance.push(prov);
            }
        }
        Ok(acc
            .into_iter()
            .map(|(pid, a)| {
                (
                    cpid(pid),
                    HitRow {
                        display: a.display,
                        facets: a.facets,
                        provenance: a.provenance,
                        confidence: if a.has_facets {
                            Confidence::clamp(a.confidence)
                        } else {
                            Confidence::certain()
                        },
                        is_stale: a.is_stale,
                    },
                )
            })
            .collect())
    }
}

async fn insert_facet(
    conn: &mut PgConnection,
    tenant: TenantId,
    id: CanonicalPersonId,
    f: &DocFacet,
) -> Result<(), SearchError> {
    let prov = serde_json::to_value(&f.provenance)
        .map_err(|e| SearchError::Backend(format!("provenance serialize: {e}")))?;
    sqlx::query(
        "INSERT INTO search_facet (tenant_id, canonical_person_id, facet_kind, value_normalized, value_display, confidence, assertion_id, provenance, redaction_flag) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(tenant.0)
    .bind(id.as_uuid())
    .bind(f.kind.as_str())
    .bind(f.value.as_str())
    .bind(&f.display)
    .bind(f.confidence.value())
    .bind(f.assertion_id.0)
    .bind(prov)
    .bind(f.redaction_flag)
    .execute(conn)
    .await
    .map_err(be)?;
    Ok(())
}

fn parse_kind(s: &str) -> Option<FacetKind> {
    match s {
        "employer" => Some(FacetKind::Employer),
        "university" => Some(FacetKind::University),
        "skill" => Some(FacetKind::Skill),
        _ => None,
    }
}

fn digest(bytes: Vec<u8>) -> Result<Sha256Digest, SearchError> {
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| SearchError::Backend("sha256 column not 32 bytes".to_string()))?;
    Ok(Sha256Digest::from_bytes(arr))
}
