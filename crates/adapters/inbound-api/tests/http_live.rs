//! The LIVE name→candidate scan over HTTP (P6-E): POST /scans with NO explicit root drives
//! discovery → fetch → extraction → graph-write → recursion, observed purely through the API (SSE
//! stream + graph/report routes). Two tiers: an offline in-memory tier, and a full
//! testcontainers-Postgres tier (the spec's CI scenario with the connector/LLM scripted offline) —
//! the whole product from a bare name, headlessly, no browser.

use std::sync::Arc;
use std::time::Duration;

use application::{
    AcquisitionMaterializer, MaterializeConfig, NodeMaterializer, PipelineConfig, PipelineParts,
    PolicyGate, ProfileGate, ScanService, SourceConnector,
};
use axum_test::TestServer;
use domain::{Clock, IdGenerator, PolicyProfile};
use inbound_api::{AppState, router};
use out_events::TokioBroadcastEventBus;
use out_persistence::{
    PostgresAccessLog, PostgresExtractionRepo, PostgresPersonGraphRepo, PostgresReportRepo,
    PostgresScanRepo,
};
use sqlx::postgres::{PgPool, PgPoolOptions};
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{ContainerAsync, GenericImage, ImageExt};
use testkit::{
    ADA_FULL_TEXT, FakeChunker, FakeEnricher, InMemoryAccessLog, InMemoryExtractionRepo,
    InMemoryPersonGraphRepo, InMemoryRawStore, InMemoryReportRepo, InMemoryScanRepo,
    ScriptedConnector, ScriptedPage, SeqIdGenerator, TestClock, ada_pass_a, ada_pass_b,
    sample_drift,
};
use time::macros::datetime;

const ADA_URL: &str = "https://example.test/ada";
const TENANT: &str = "00000000-0000-0000-0000-00000000abcd";

fn scripted_connector() -> ScriptedConnector {
    ScriptedConnector::new(Arc::new(InMemoryRawStore::new()))
        .with_candidates(
            "Ada Lovelace",
            vec![("Ada Lovelace".to_string(), ADA_URL.to_string(), 0.95)],
        )
        .with_candidates("Charles Babbage", vec![])
        .with_page(
            ADA_URL,
            ScriptedPage::Body(ADA_FULL_TEXT.as_bytes().to_vec()),
        )
}

fn seams() -> (Arc<dyn Clock>, Arc<dyn IdGenerator>, Arc<dyn IdGenerator>) {
    (
        Arc::new(TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC))),
        Arc::new(SeqIdGenerator::starting_at(1_600_000_000_000, 0)),
        Arc::new(SeqIdGenerator::starting_at(1_650_000_000_000, 0)),
    )
}

fn materializer(
    graph: Arc<dyn application::PersonGraphRepo>,
    extraction: Arc<dyn application::ExtractionRepo>,
    gate: Arc<dyn PolicyGate>,
    clock: Arc<dyn Clock>,
    acq_ids: Arc<dyn IdGenerator>,
) -> Arc<dyn NodeMaterializer> {
    let connectors: Vec<Arc<dyn SourceConnector>> = vec![Arc::new(scripted_connector())];
    let parts = PipelineParts {
        enricher: Arc::new(FakeEnricher::scripted(
            ada_pass_a(),
            ada_pass_b(),
            sample_drift(),
        )),
        chunker: Arc::new(FakeChunker),
        extraction,
        config: PipelineConfig::default(),
    };
    Arc::new(AcquisitionMaterializer::new(
        connectors,
        graph,
        parts,
        gate,
        clock,
        acq_ids,
        MaterializeConfig::default(),
    ))
}

/// The offline in-memory live server.
fn live_server(profile: PolicyProfile) -> TestServer {
    let (clock, svc_ids, acq_ids) = seams();
    let repo_ids: Arc<dyn IdGenerator> =
        Arc::new(SeqIdGenerator::starting_at(1_700_000_000_000, 0));
    let graph = Arc::new(InMemoryPersonGraphRepo::new(clock.clone(), repo_ids));
    let gate: Arc<dyn PolicyGate> = Arc::new(ProfileGate::from_profile(profile));
    let events = Arc::new(TokioBroadcastEventBus::new());
    let mat = materializer(
        graph.clone(),
        // The persist owns the graph write (like Postgres): the fake writes through to the graph.
        Arc::new(InMemoryExtractionRepo::new()),
        gate.clone(),
        clock.clone(),
        acq_ids,
    );
    let scans = Arc::new(ScanService::new(
        graph,
        Arc::new(InMemoryScanRepo::new()),
        Arc::new(InMemoryReportRepo::new()),
        events.clone(),
        gate,
        Arc::new(InMemoryAccessLog::new()),
        clock,
        svc_ids,
        mat,
    ));
    TestServer::new(router(AppState::new(scans, events, 15))).unwrap()
}

/// POST a NAME-ONLY scan (no root) and return its id.
async fn post_name_scan(server: &TestServer, depth: u16) -> String {
    let res = server
        .post("/scans")
        .add_header("x-tenant-id", TENANT)
        .json(&serde_json::json!({
            "name": "Ada Lovelace",
            "depth": depth,
            "sources": ["public_web"],
        }))
        .await;
    res.assert_status(axum::http::StatusCode::ACCEPTED);
    res.json::<serde_json::Value>()["scan_id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn sse_to_completion(server: &TestServer, id: &str) -> String {
    let sse = server
        .get(&format!("/scans/{id}/events"))
        .add_header("x-tenant-id", TENANT)
        .await;
    sse.assert_status_ok();
    sse.text()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_only_scan_runs_the_full_live_pipeline_over_http() {
    let server = live_server(PolicyProfile::Dev);
    let id = post_name_scan(&server, 1).await;
    let transcript = sse_to_completion(&server, &id).await;

    assert_eq!(
        transcript.matches("event: NodeExpanded").count(),
        2,
        "candidate + the extraction-discovered associate: {transcript}"
    );
    assert!(transcript.contains("\"kind\":\"Completed\""));

    let graph = server
        .get(&format!("/scans/{id}/graph"))
        .add_header("x-tenant-id", TENANT)
        .await;
    graph.assert_status_ok();
    let body = graph.json::<serde_json::Value>();
    let nodes = body["nodes"].as_array().unwrap();
    assert_eq!(
        nodes.len(),
        2,
        "Ada + Babbage materialized from a bare name"
    );
    assert_eq!(body["edges"].as_array().unwrap().len(), 1);
    // Every datum carries the recording seams; extracted ones carry byte spans.
    let ada_data = nodes[0]["data"].as_array().unwrap();
    assert!(
        ada_data
            .iter()
            .all(|d| d["provenance"].is_object() && d["confidence"].is_number()),
        "provenance + confidence on every datum"
    );
    assert!(
        ada_data
            .iter()
            .any(|d| d["field"] == "employer" && d["source_span"]["quote"].is_string()),
        "span-grounded extraction evidence: {ada_data:#?}"
    );

    // The live body conforms to the served schema (the P7 contract).
    let schema = server
        .get("/schema/graph.json")
        .await
        .json::<serde_json::Value>();
    let validator = jsonschema::validator_for(&schema).expect("schema compiles");
    assert!(validator.is_valid(&body));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_gated_live_scan_stops_explicitly_under_compliant() {
    let server = live_server(PolicyProfile::Compliant);
    let id = post_name_scan(&server, 1).await;
    let transcript = sse_to_completion(&server, &id).await;
    assert_eq!(transcript.matches("event: NodeExpanded").count(), 1);
    assert!(
        transcript.contains("\"kind\":\"PolicyGated\"")
            && transcript.contains("associate_expansion"),
        "{transcript}"
    );
}

/// Spin a fresh pgvector container + run migrations (same harness as out-persistence).
async fn fresh_db() -> (ContainerAsync<GenericImage>, PgPool) {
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
    let pool = {
        let mut pool = None;
        for _ in 0..40 {
            if let Ok(p) = PgPoolOptions::new().max_connections(4).connect(&url).await {
                pool = Some(p);
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        pool.expect("postgres never became ready")
    };
    sqlx::migrate!("../../../migrations")
        .run(&pool)
        .await
        .expect("migrate");
    (container, pool)
}

/// The spec's CI scenario: the api wired over REAL Postgres, connectors + LLM scripted offline;
/// a bare name in → SSE stream + graph + report out, everything durable in PG.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_live_scan_over_postgres_from_a_bare_name() {
    let (_container, pool) = fresh_db().await;
    let (clock, svc_ids, acq_ids) = seams();
    let repo_ids: Arc<dyn IdGenerator> =
        Arc::new(SeqIdGenerator::starting_at(1_700_000_000_000, 0));

    let graph = Arc::new(PostgresPersonGraphRepo::new(
        pool.clone(),
        clock.clone(),
        repo_ids.clone(),
    ));
    let gate: Arc<dyn PolicyGate> = Arc::new(ProfileGate::from_profile(PolicyProfile::Dev));
    let events = Arc::new(TokioBroadcastEventBus::new());
    let mat = materializer(
        graph.clone(),
        // run-only: the SCAN owns the per-(scan,node) graph write; the run row is provenance only.
        Arc::new(PostgresExtractionRepo::run_only(
            pool.clone(),
            clock.clone(),
            repo_ids.clone(),
        )),
        gate.clone(),
        clock.clone(),
        acq_ids,
    );
    let scans = Arc::new(ScanService::new(
        graph,
        Arc::new(PostgresScanRepo::new(pool.clone())),
        Arc::new(PostgresReportRepo::new(pool.clone())),
        events.clone(),
        gate,
        Arc::new(PostgresAccessLog::new(pool.clone(), repo_ids)),
        clock,
        svc_ids,
        mat,
    ));
    let server = TestServer::new(router(AppState::new(scans, events, 15))).unwrap();

    let id = post_name_scan(&server, 1).await;
    let transcript = sse_to_completion(&server, &id).await;
    assert_eq!(
        transcript.matches("event: NodeExpanded").count(),
        2,
        "{transcript}"
    );
    assert!(transcript.contains("\"kind\":\"Completed\""));

    let body = server
        .get(&format!("/scans/{id}/graph"))
        .add_header("x-tenant-id", TENANT)
        .await
        .json::<serde_json::Value>();
    let nodes = body["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 2, "the graph is durable in Postgres");
    assert!(nodes.iter().all(|n| n["report"].is_object()));

    // The report route serves the persisted render for the root person.
    let pid = nodes[0]["person_id"].as_str().unwrap();
    let report = server
        .get(&format!("/scans/{id}/persons/{pid}/report"))
        .add_header("x-tenant-id", TENANT)
        .await;
    report.assert_status_ok();
    assert!(report.json::<serde_json::Value>()["rendered"].is_object());
}
