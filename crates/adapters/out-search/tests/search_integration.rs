//! P5 search persistence against a real pgvector/pgvector:pg16 via testcontainers (Docker-gated, like
//! the P2/P4 suites). The headline: `PostgresFtsIndex` passes the SAME `search_index_contract` the
//! in-memory fake passes (fakes cannot drift). Plus adapter-specific proofs: HNSW vector search
//! returns neighbors (membership, non-gating), the dimension guard rejects a non-3072 embedding, and
//! an embedding's provenance (model/dimension/version/input_sha256) round-trips losslessly.

use std::time::Duration;

use application::{DocFacet, SearchDocument, SearchIndex, StoredEmbedding};
use domain::{
    AssertionId, CanonicalPersonId, Confidence, Dimension, DisplayName, EfSearch, EmbedderVersion,
    Embedding, EmbeddingModel, FacetKind, Limit, PersonId, Sha256Digest, TenantId, Timestamp,
    normalize_facet,
};
use out_search::PostgresFtsIndex;
use sqlx::Row;
use sqlx::postgres::{PgPool, PgPoolOptions};
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, GenericImage, ImageExt};
use testkit::contracts::search_index::search_index_contract;
use testkit::sample_provenance;
use time::macros::datetime;
use uuid::Uuid;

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

fn person(n: u128) -> CanonicalPersonId {
    CanonicalPersonId(PersonId(Uuid::from_u128(n)))
}

fn embedding(tenant: TenantId, id: CanonicalPersonId, seed: f32, dim: usize) -> StoredEmbedding {
    StoredEmbedding {
        tenant_id: tenant,
        canonical_person_id: id,
        model: EmbeddingModel("text-embedding-3-large".to_string()),
        dimension: Dimension(dim as u32),
        extractor_version: EmbedderVersion("2024-10-21".to_string()),
        input_sha256: Sha256Digest::from_bytes([0x33; 32]),
        embedding: Embedding::new(vec![seed; dim]).unwrap(),
        embedded_at: Timestamp::new(datetime!(2020-01-01 0:00 UTC)),
    }
}

#[tokio::test]
async fn postgres_passes_search_contract() {
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let index = PostgresFtsIndex::new(pool);
    // The exact suite the in-memory reference store passes — anti-drift.
    search_index_contract(&index).await;
}

#[tokio::test]
async fn hnsw_vector_search_returns_neighbors() {
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let index = PostgresFtsIndex::new(pool);
    let t = TenantId(Uuid::from_u128(0xA));
    // Two 3072-dim embeddings; a query near one returns a NON-EMPTY set (membership only — ANN order
    // is approximate + non-gating).
    index
        .upsert_embedding(&embedding(t, person(1), 1.0, 3072))
        .await
        .unwrap();
    index
        .upsert_embedding(&embedding(t, person(2), -1.0, 3072))
        .await
        .unwrap();
    let q = Embedding::new(vec![1.0_f32; 3072]).unwrap();
    let hits = index
        .vector_search(t, &q, Limit::new(10).unwrap(), EfSearch(100))
        .await
        .unwrap();
    assert!(!hits.is_empty(), "HNSW returns neighbors");
    assert!(
        hits.iter().any(|h| h.id == person(1)),
        "the near vector is a neighbor"
    );
    // tenant isolation on the vector path.
    let other = TenantId(Uuid::from_u128(0xB));
    assert!(
        index
            .vector_search(other, &q, Limit::new(10).unwrap(), EfSearch(100))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn dimension_guard_rejects_non_3072() {
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let index = PostgresFtsIndex::new(pool);
    let t = TenantId(Uuid::from_u128(0xC));
    let err = index
        .upsert_embedding(&embedding(t, person(1), 0.5, 1536))
        .await
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("dimension"),
        "a non-3072 embedding is rejected: {err:?}"
    );
}

#[tokio::test]
async fn embedding_provenance_round_trips() {
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let index = PostgresFtsIndex::new(pool.clone());
    let t = TenantId(Uuid::from_u128(0xD));
    index
        .upsert_embedding(&embedding(t, person(1), 0.25, 3072))
        .await
        .unwrap();

    let mut conn = pool.acquire().await.unwrap();
    sqlx::query("SELECT set_config('app.tenant', $1, false)")
        .bind(t.0.to_string())
        .execute(&mut *conn)
        .await
        .unwrap();
    let row = sqlx::query(
        "SELECT model, dimension, extractor_version, input_sha256 FROM search_embedding WHERE tenant_id = $1",
    )
    .bind(t.0)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    assert_eq!(row.get::<String, _>("model"), "text-embedding-3-large");
    assert_eq!(row.get::<i32, _>("dimension"), 3072);
    assert_eq!(row.get::<String, _>("extractor_version"), "2024-10-21");
    assert_eq!(
        row.get::<Vec<u8>, _>("input_sha256"),
        vec![0x33; 32],
        "input_sha256 round-trips"
    );
}

fn docfacet(kind: FacetKind, value: &str, conf: f64) -> DocFacet {
    DocFacet {
        kind,
        value: normalize_facet(value),
        display: value.to_string(),
        confidence: Confidence::clamp(conf),
        assertion_id: AssertionId(Uuid::from_u128(0xA55E)),
        provenance: sample_provenance(),
        redaction_flag: false,
    }
}

fn doc_with(tenant: TenantId, id: CanonicalPersonId, facets: Vec<DocFacet>) -> SearchDocument {
    SearchDocument {
        tenant_id: tenant,
        canonical_person_id: id,
        display: Some(DisplayName("P".to_string())),
        body_text: "body text".to_string(),
        facets,
        golden_fingerprint: Sha256Digest::from_bytes([0x44; 32]),
        lang: "simple".to_string(),
        built_at: Timestamp::new(datetime!(2020-01-01 0:00 UTC)),
    }
}

#[tokio::test]
async fn hydrate_orders_facets_deterministically() {
    // Regression: hydrate_hits had no ORDER BY, so within-kind facet order followed the query plan.
    // Insert two skills out of value order; hydrate must return them value-sorted (alpha < zebra).
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let index = PostgresFtsIndex::new(pool);
    let t = TenantId(Uuid::from_u128(0xE1));
    index
        .upsert_document(&doc_with(
            t,
            person(1),
            vec![
                docfacet(FacetKind::Skill, "zebra", 0.9),
                docfacet(FacetKind::Skill, "alpha", 0.9),
            ],
        ))
        .await
        .unwrap();
    let rows = index.hydrate_hits(t, &[person(1)]).await.unwrap();
    let skills: Vec<String> = rows[&person(1)].facets[&FacetKind::Skill]
        .iter()
        .map(|f| f.value.as_str().to_string())
        .collect();
    assert_eq!(
        skills,
        vec!["alpha", "zebra"],
        "facets are value-sorted, plan-independent"
    );
}

#[tokio::test]
async fn hydrate_preserves_zero_confidence() {
    // Regression: the `confidence > 0.0` sentinel reported a real 0.0-confidence facet as certain(1.0).
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let index = PostgresFtsIndex::new(pool);
    let t = TenantId(Uuid::from_u128(0xE2));
    index
        .upsert_document(&doc_with(
            t,
            person(1),
            vec![docfacet(FacetKind::Skill, "rust", 0.0)],
        ))
        .await
        .unwrap();
    let rows = index.hydrate_hits(t, &[person(1)]).await.unwrap();
    assert_eq!(
        rows[&person(1)].confidence.value(),
        0.0,
        "a real facet at confidence 0.0 stays 0.0, not certain(1.0)"
    );
}
