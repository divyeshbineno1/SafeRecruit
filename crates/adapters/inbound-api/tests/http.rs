//! HTTP integration tests over the axum router (in-process via axum-test), wired with the in-memory
//! reference stores + the REAL TokioBroadcastEventBus (so SSE is exercised for real). The event
//! stream is the single source of truth these tests assert on. The Postgres adapters are proven
//! separately by the P6-B/C shared contracts; here the focus is the HTTP behaviour: 202 + spawn,
//! loss-free SSE, CLI/API parity renderer, dual-profile gating, tenant isolation, list, report.

use std::sync::Arc;

use application::{GraphMaterializer, PersonGraphRepo, PolicyGate, ProfileGate, ScanService};
use axum_test::TestServer;
use domain::{Clock, IdGenerator, PersonId, PolicyProfile};
use inbound_api::{AppState, router};
use out_events::TokioBroadcastEventBus;
use testkit::{
    AdaFixture, InMemoryAccessLog, InMemoryPersonGraphRepo, InMemoryReportRepo, InMemoryScanRepo,
    SeqIdGenerator, TestClock, sample_provenance,
};
use time::macros::datetime;

struct Api {
    server: TestServer,
    fixture: AdaFixture,
}

async fn api(profile: PolicyProfile) -> Api {
    let clock: Arc<dyn Clock> = Arc::new(TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC)));
    let repo_ids: Arc<dyn IdGenerator> =
        Arc::new(SeqIdGenerator::starting_at(1_700_000_000_000, 0));
    let svc_ids: Arc<dyn IdGenerator> = Arc::new(SeqIdGenerator::starting_at(1_600_000_000_000, 0));
    let graph = Arc::new(InMemoryPersonGraphRepo::new(clock.clone(), repo_ids));
    let fixture = AdaFixture::build();

    let prov = sample_provenance();
    graph
        .upsert_person(fixture.tenant, &fixture.ada, &prov)
        .await
        .unwrap();
    for a in &fixture.associates {
        graph.upsert_person(fixture.tenant, a, &prov).await.unwrap();
    }
    for d in &fixture.datums {
        graph.upsert_datum(fixture.tenant, d).await.unwrap();
    }
    for e in &fixture.edges {
        graph.add_edge(fixture.tenant, e).await.unwrap();
    }

    let events = Arc::new(TokioBroadcastEventBus::new());
    let gate: Arc<dyn PolicyGate> = Arc::new(ProfileGate::from_profile(profile));
    let scans = Arc::new(ScanService::new(
        graph,
        Arc::new(InMemoryScanRepo::new()),
        Arc::new(InMemoryReportRepo::new()),
        events.clone(),
        gate,
        Arc::new(InMemoryAccessLog::new()),
        clock,
        svc_ids,
        Arc::new(GraphMaterializer),
    ));
    let state = AppState::new(scans, events, 15);
    let server = TestServer::new(router(state)).unwrap();
    Api { server, fixture }
}

fn tenant_str(a: &Api) -> String {
    a.fixture.tenant.0.to_string()
}

fn scan_body(a: &Api, depth: u16) -> serde_json::Value {
    serde_json::json!({
        "name": "Ada Lovelace",
        "root": a.fixture.ada_id().0.to_string(),
        "depth": depth,
        "sources": ["public_web"],
    })
}

/// POST a scan and return its id.
async fn start_scan(a: &Api, depth: u16) -> String {
    let res = a
        .server
        .post("/scans")
        .add_header("x-tenant-id", tenant_str(a))
        .json(&scan_body(a, depth))
        .await;
    res.assert_status(axum::http::StatusCode::ACCEPTED);
    res.json::<serde_json::Value>()["scan_id"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Consume a scan's SSE stream to completion (it ends on the terminal) and return the raw frames.
async fn consume_sse(a: &Api, id: &str) -> String {
    let sse = a
        .server
        .get(&format!("/scans/{id}/events"))
        .add_header("x-tenant-id", tenant_str(a))
        .await;
    sse.assert_status_ok();
    sse.text()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn healthz_reports_the_active_profile() {
    let a = api(PolicyProfile::Dev).await;
    let res = a.server.get("/healthz").await;
    res.assert_status_ok();
    let body = res.json::<serde_json::Value>();
    assert_eq!(body["profile"], "dev");
    assert_eq!(body["expansion_allowed"], true);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_tenant_is_400() {
    let a = api(PolicyProfile::Dev).await;
    a.server
        .post("/scans")
        .json(&scan_body(&a, 1))
        .await
        .assert_status(axum::http::StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_scan_over_http_dev_streams_to_completion() {
    let a = api(PolicyProfile::Dev).await;
    let id = start_scan(&a, 1).await;

    // Consume the SSE stream to completion (it ends on the terminal ScanStopped).
    let sse = a
        .server
        .get(&format!("/scans/{id}/events"))
        .add_header("x-tenant-id", tenant_str(&a))
        .await;
    sse.assert_status_ok();
    let text = sse.text();
    assert!(text.contains("event: ReportReady"), "a report became ready");
    assert!(
        text.contains("event: ScanStopped") && text.contains("\"kind\":\"Completed\""),
        "the stream ends in ScanStopped{{Completed}}: {text}"
    );

    // The graph body is the shared render_graph_contract (CLI/API parity renderer).
    let graph = a
        .server
        .get(&format!("/scans/{id}/graph"))
        .add_header("x-tenant-id", tenant_str(&a))
        .await;
    graph.assert_status_ok();
    assert!(
        graph.headers().contains_key("x-snapshot-seq"),
        "the snapshot watermark header is present"
    );
    let body = graph.json::<serde_json::Value>();
    let nodes = body["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 5, "candidate + 4 associates");
    assert!(
        nodes
            .iter()
            .all(|n| n["boundary"] == false && n["report"].is_object()),
        "dev: every node expanded + reported"
    );
    assert_eq!(body["stopped"]["kind"], "Completed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compliant_gates_over_http_with_a_non_silent_terminal() {
    let a = api(PolicyProfile::Compliant).await;
    let id = start_scan(&a, 1).await;

    let text = a
        .server
        .get(&format!("/scans/{id}/events"))
        .add_header("x-tenant-id", tenant_str(&a))
        .await
        .text();
    assert!(
        text.contains("\"kind\":\"PolicyGated\"") && text.contains("associate_expansion"),
        "compliant stream ends in ScanStopped{{PolicyGated}}: {text}"
    );
    // exactly one NodeExpanded (the candidate) — no expansion past depth 0.
    assert_eq!(
        text.matches("event: NodeExpanded").count(),
        1,
        "no NodeExpanded past depth 0"
    );

    let body = a
        .server
        .get(&format!("/scans/{id}/graph"))
        .add_header("x-tenant-id", tenant_str(&a))
        .await
        .json::<serde_json::Value>();
    let boundary = body["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["boundary"] == true)
        .count();
    assert_eq!(boundary, 4, "4 associates drawn-but-unexpanded");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cross_tenant_reads_are_404_not_a_leak() {
    let a = api(PolicyProfile::Dev).await;
    let id = start_scan(&a, 1).await;
    let other = uuid::Uuid::from_u128(0xDEAD).to_string();

    a.server
        .get(&format!("/scans/{id}/graph"))
        .add_header("x-tenant-id", &other)
        .await
        .assert_status(axum::http::StatusCode::NOT_FOUND);
    a.server
        .get(&format!("/scans/{id}/events"))
        .add_header("x-tenant-id", &other)
        .await
        .assert_status(axum::http::StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_scans_is_tenant_scoped() {
    let a = api(PolicyProfile::Dev).await;
    let _ = start_scan(&a, 0).await;
    let list = a
        .server
        .get("/scans")
        .add_header("x-tenant-id", tenant_str(&a))
        .await;
    list.assert_status_ok();
    assert_eq!(
        list.json::<serde_json::Value>()["scans"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // a different tenant sees none.
    let empty = a
        .server
        .get("/scans")
        .add_header("x-tenant-id", uuid::Uuid::from_u128(0xB0B).to_string())
        .await;
    assert_eq!(
        empty.json::<serde_json::Value>()["scans"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn report_route_returns_the_versioned_render() {
    let a = api(PolicyProfile::Dev).await;
    let id = start_scan(&a, 1).await;
    // drain the stream so the scan finishes + reports persist.
    let _ = a
        .server
        .get(&format!("/scans/{id}/events"))
        .add_header("x-tenant-id", tenant_str(&a))
        .await
        .text();
    let pid = PersonId(a.fixture.ada_id().0).0.to_string();
    let report = a
        .server
        .get(&format!("/scans/{id}/persons/{pid}/report"))
        .add_header("x-tenant-id", tenant_str(&a))
        .await;
    report.assert_status_ok();
    let body = report.json::<serde_json::Value>();
    assert_eq!(body["version"], 1);
    assert!(body["rendered"].is_object());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reconnect_resumes_after_a_cursor() {
    let a = api(PolicyProfile::Dev).await;
    let id = start_scan(&a, 1).await;
    // full stream, then a resume from seq 1 must NOT include ScanStarted (seq 1).
    let _ = a
        .server
        .get(&format!("/scans/{id}/events"))
        .add_header("x-tenant-id", tenant_str(&a))
        .await
        .text();
    let resumed = a
        .server
        .get(&format!("/scans/{id}/events?after=1"))
        .add_header("x-tenant-id", tenant_str(&a))
        .await
        .text();
    assert!(
        !resumed.contains("event: ScanStarted"),
        "resume from seq 1 excludes the first event"
    );
    assert!(
        resumed.contains("event: ScanStopped"),
        "resume still ends on the terminal"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn openapi_is_served() {
    let a = api(PolicyProfile::Dev).await;
    let res = a.server.get("/openapi.json").await;
    res.assert_status_ok();
    let doc = res.json::<serde_json::Value>();
    // The served doc IS the generated one (the same value gen-openapi emits into web/).
    assert_eq!(doc, inbound_api::openapi_json());
    assert_eq!(doc["openapi"].as_str().unwrap().chars().next(), Some('3'));
    assert!(doc["components"]["schemas"]["CreateScanRequest"].is_object());
    // Every registered route is a documented operation — paths never regress to {}.
    let paths = doc["paths"].as_object().unwrap();
    for route in [
        "/healthz",
        "/scans",
        "/scans/{id}/graph",
        "/scans/{id}/events",
        "/scans/{id}/persons/{pid}/report",
        "/openapi.json",
        "/schema/graph.json",
        "/schema/events.json",
    ] {
        assert!(paths.contains_key(route), "undocumented route {route}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn contract_schemas_are_served() {
    let a = api(PolicyProfile::Dev).await;

    // No tenant header required — the schemas are public contract docs, like /openapi.json.
    let events = a.server.get("/schema/events.json").await;
    events.assert_status_ok();
    assert_eq!(
        events.json::<serde_json::Value>(),
        inbound_api::events_schema_json(),
        "served events schema == the generated one"
    );

    let graph = a.server.get("/schema/graph.json").await;
    graph.assert_status_ok();
    assert_eq!(
        graph.json::<serde_json::Value>(),
        inbound_api::graph_schema_json(),
        "served graph schema == the generated one"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_graph_body_validates_against_the_served_graph_schema() {
    let a = api(PolicyProfile::Dev).await;
    let id = start_scan(&a, 1).await;
    consume_sse(&a, &id).await;

    let res = a
        .server
        .get(&format!("/scans/{id}/graph"))
        .add_header("X-Tenant-Id", tenant_str(&a))
        .await;
    res.assert_status_ok();
    let schema = a
        .server
        .get("/schema/graph.json")
        .await
        .json::<serde_json::Value>();
    let validator = jsonschema::validator_for(&schema).expect("graph schema compiles");
    let body = res.json::<serde_json::Value>();
    assert!(
        validator.is_valid(&body),
        "the live GET /graph body must conform to the served schema: {body:#}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_sse_payloads_validate_against_the_served_events_schema() {
    let a = api(PolicyProfile::Dev).await;
    let id = start_scan(&a, 1).await;
    let transcript = consume_sse(&a, &id).await;

    let schema = a
        .server
        .get("/schema/events.json")
        .await
        .json::<serde_json::Value>();
    let validator = jsonschema::validator_for(&schema).expect("events schema compiles");
    let mut checked = 0;
    for line in transcript.lines() {
        if let Some(json) = line.strip_prefix("data: ") {
            let payload: serde_json::Value = serde_json::from_str(json).expect("SSE data is JSON");
            assert!(
                validator.is_valid(&payload),
                "a live SSE payload must conform to the served schema: {payload:#}"
            );
            checked += 1;
        }
    }
    assert!(checked >= 3, "the stream carried real payloads ({checked})");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rootless_scan_is_400_when_no_acquisition_is_wired() {
    let a = api(PolicyProfile::Dev).await;
    let res = a
        .server
        .post("/scans")
        .add_header("x-tenant-id", tenant_str(&a))
        .json(&serde_json::json!({
            "name": "Ada Lovelace",
            "depth": 1,
            "sources": ["public_web"],
        }))
        .await;
    res.assert_status(axum::http::StatusCode::BAD_REQUEST);
}
