//! Integration tests against a real pgvector/pgvector:pg16 via testcontainers. The headline test
//! runs the SAME shared contract suites the in-memory reference store passes — proving the Postgres
//! adapter cannot drift. Requires Docker (the P2 integration stage runs on a Linux Docker runner).

use std::sync::Arc;
use std::time::Duration;

use application::{PersonGraphRepo, PolicyProfile as AppProfile, RepoError};
use domain::{
    Clock, DatumId, DatumValue, Field, IdGenerator, PersonId, PolicyProfile, SubjectRef, TenantId,
};
use out_persistence::{
    PostgresAccessLog, PostgresPersonGraphRepo, PostgresReportRepo, PostgresScanRepo, connect,
};
use sqlx::postgres::{PgPool, PgPoolOptions};
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, GenericImage, ImageExt};
use testkit::DatumBuilder;
use testkit::contracts::access_log::access_log_contract;
use testkit::contracts::person_graph::person_graph_contract;
use testkit::contracts::report_repo::report_repo_contract;
use testkit::contracts::scan_repo::scan_repo_contract;
use testkit::{SeqIdGenerator, TestClock};
use time::macros::datetime;

fn clock() -> Arc<dyn Clock> {
    Arc::new(TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC)))
}
fn ids() -> Arc<dyn IdGenerator> {
    Arc::new(SeqIdGenerator::starting_at(1_577_836_800_000, 0))
}

/// Spin a fresh pgvector container, connect (with a readiness retry loop — Postgres prints "ready"
/// twice on init), and run migrations. Returns the live container (kept alive) + its URL.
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

    // Connect-retry (not log-line waiting) for readiness.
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

#[tokio::test]
async fn postgres_passes_person_graph_contract() {
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let repo = PostgresPersonGraphRepo::new(pool, clock(), ids());
    // The exact suite the in-memory reference store passes — anti-drift.
    person_graph_contract(&repo).await;
}

#[tokio::test]
async fn postgres_passes_access_log_contract_dual_profile() {
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let log = PostgresAccessLog::new(pool, ids());
    access_log_contract(&log, PolicyProfile::Dev).await;
    access_log_contract(&log, PolicyProfile::Compliant).await;
}

#[tokio::test]
async fn postgres_passes_scan_repo_contract() {
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let repo = PostgresScanRepo::new(pool);
    // The exact suite the in-memory reference store passes — anti-drift (two-phase lifecycle, jsonb
    // ScanStopReason round-trip, keyset paging, tenant isolation).
    scan_repo_contract(&repo).await;
}

#[tokio::test]
async fn postgres_passes_report_repo_contract() {
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let repo = PostgresReportRepo::new(pool);
    report_repo_contract(&repo).await;
}

#[tokio::test]
async fn exclusion_rejects_overlapping_current_assertion() {
    // The one-current-golden EXCLUDE must reject a second overlapping current row (DoD).
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let mut tx = pool.begin().await.unwrap();
    let t = "11111111-1111-1111-1111-111111111111";
    let s = "22222222-2222-2222-2222-222222222222";
    let subj = "33333333-3333-3333-3333-333333333333";
    sqlx::query("SELECT set_config('app.tenant',$1,true)")
        .bind(t)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO source(source_id,tenant_id,source_kind,method,authority,captured_at,tx_from) VALUES ($1::uuid,$2::uuid,'web','fetch',50,now(),now())")
        .bind(s).bind(t).execute(&mut *tx).await.unwrap();
    let ins = |aid: &'static str, v: &'static str| {
        format!(
            "INSERT INTO assertion(assertion_id,tenant_id,subject_kind,subject_id,predicate,object_kind,value_json,source_id,extractor,extractor_version,method,confidence,prov_confidence,is_current,valid_from,tx_from) VALUES ('{aid}'::uuid,'{t}'::uuid,'person','{subj}'::uuid,'employer','literal','{v}'::jsonb,'{s}'::uuid,'x','1','fetch',0.9,0.9,true,'2020-01-01',now())"
        )
    };
    sqlx::query(&ins("44444444-4444-4444-4444-444444444444", "\"A\""))
        .execute(&mut *tx)
        .await
        .unwrap();
    let err = sqlx::query(&ins("55555555-5555-5555-5555-555555555555", "\"B\""))
        .execute(&mut *tx)
        .await
        .expect_err("second overlapping current row must be rejected");
    match err {
        sqlx::Error::Database(db) => {
            assert_eq!(db.code().as_deref(), Some("23P01"), "exclusion_violation")
        }
        other => panic!("expected a database exclusion error, got {other:?}"),
    }
}

#[tokio::test]
async fn duplicate_assertion_id_is_a_typed_repo_error() {
    // A PK violation must surface as a typed RepoError via the ACL, never a raw sqlx panic.
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    let repo = PostgresPersonGraphRepo::new(pool, clock(), ids());
    let t = TenantId(uuid::Uuid::from_u128(0xA));
    let datum = DatumBuilder::new(
        DatumId(uuid::Uuid::from_u128(0xD1)),
        t,
        SubjectRef::Person(PersonId(uuid::Uuid::from_u128(0x100))),
        Field::Skill,
    )
    .value(DatumValue::Text("rust".to_string()))
    .build();
    repo.upsert_datum(t, &datum).await.expect("first insert ok");
    let err = repo
        .upsert_datum(t, &datum)
        .await
        .expect_err("duplicate assertion_id must error");
    assert!(
        matches!(
            err,
            RepoError::Unavailable(_) | RepoError::SerializationConflict
        ),
        "typed RepoError, got {err:?}"
    );
}

#[tokio::test]
async fn dev_refuses_prod_tagged_datastore() {
    let (_c, url) = fresh_db().await;
    let pool = connect_retry(&url).await;
    // Re-tag the datastore as prod, then a dev connect must be refused.
    sqlx::query("UPDATE saferecruit_meta SET datastore_class = 'prod'")
        .execute(&pool)
        .await
        .expect("retag");
    let err = connect(&url, AppProfile::Dev).await.unwrap_err();
    assert_eq!(err, application::RepoError::DevRefusesProdDatastore);
    // Compliant is allowed against a prod-tagged store.
    assert!(connect(&url, AppProfile::Compliant).await.is_ok());
}
