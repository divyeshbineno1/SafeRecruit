//! CLI/API byte-parity: `GET /scans/{id}/graph` HTTP body == `saferecruit graph` stdout, for the
//! SAME scan, in BOTH profiles. Both adapters render the SAME `GraphContract` (produced by the
//! shared `ScanService::graph` + `render_graph_contract`) — the API via axum `Json(contract)`, the
//! CLI via `inbound_cli::render_graph`. This test drives one in-memory ScanService through both
//! presenters and asserts the bytes are identical, locking the two adapters together so a change to
//! either serialization surface (pretty vs compact, field order) breaks the build.

use std::sync::Arc;

use application::{
    Actor, GraphMaterializer, PersonGraphRepo, PolicyGate, ProfileGate, ScanCommand, ScanService,
};
use axum_test::TestServer;
use domain::{Clock, Depth, IdGenerator, PolicyProfile, ScanBudget, SourceId};
use inbound_api::{AppState, router};
use out_events::TokioBroadcastEventBus;
use testkit::{
    AdaFixture, InMemoryAccessLog, InMemoryPersonGraphRepo, InMemoryReportRepo, InMemoryScanRepo,
    SeqIdGenerator, TestClock, sample_provenance,
};
use time::macros::datetime;

/// A seeded ScanService + a router sharing it, so the same scan is renderable through both adapters.
struct Both {
    scans: Arc<ScanService>,
    server: TestServer,
    fixture: AdaFixture,
}

async fn both(profile: PolicyProfile) -> Both {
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
    let server = TestServer::new(router(AppState::new(scans.clone(), events, 15))).unwrap();
    Both {
        scans,
        server,
        fixture,
    }
}

async fn parity(profile: PolicyProfile) {
    let b = both(profile).await;
    let tenant = b.fixture.tenant;
    let tenant_hdr = tenant.0.to_string();

    // Drive the scan to its TERMINAL synchronously (start + run), so `set_stopped` has persisted
    // stopped_reason + the snapshot watermark BEFORE either render reads them. (A POST-spawned run
    // publishes the terminal SSE event strictly before `set_stopped`, so a graph read racing that
    // persist could see `stopped: null` — this deterministic drive removes that window so the test
    // isolates presentation parity, not the eventual-consistency of the terminal.)
    let cmd = ScanCommand {
        tenant,
        root: Some(b.fixture.ada_id()),
        name: "Ada Lovelace".to_string(),
        depth: Depth(1),
        budget: ScanBudget(500),
        sources: vec![SourceId::new("public_web").unwrap()],
        actor: Actor::new("cli"),
    };
    let scan_id = b.scans.start(&cmd).await.unwrap();
    b.scans.run(scan_id, &cmd).await.unwrap();

    // API presenter: the raw HTTP body bytes of GET /graph.
    let http = b
        .server
        .get(&format!("/scans/{}/graph", scan_id.0))
        .add_header("x-tenant-id", &tenant_hdr)
        .await;
    http.assert_status_ok();
    let api_bytes = http.into_bytes();

    // CLI presenter: the shared ScanService::graph contract rendered by the CLI adapter.
    let (contract, _seq) = b
        .scans
        .graph(tenant, scan_id, &Actor::new("cli"))
        .await
        .unwrap();
    let cli_string = inbound_cli::render_graph(&contract);

    assert_eq!(
        api_bytes.as_ref(),
        cli_string.as_bytes(),
        "CLI `graph` stdout must equal the API GET /graph body byte-for-byte ({profile:?})"
    );

    // Non-trivial content: the parity bytes carry the candidate + a persisted terminal (not two
    // identically-empty renders). Parse the shared contract and assert real structure.
    assert!(!contract.nodes.is_empty(), "the candidate is materialized");
    assert!(
        contract
            .nodes
            .iter()
            .any(|n| n.person_id == b.fixture.ada_id()),
        "the Ada candidate node is present in the parity graph"
    );
    assert!(
        contract.stopped.is_some(),
        "the terminal reason is persisted + rendered (never a silent null-stop under parity)"
    );
    // The datum recording seams ride through the shared contract on both adapters.
    assert!(
        contract
            .nodes
            .iter()
            .flat_map(|n| &n.data)
            .all(|d| (0.0..=1.0).contains(&d.confidence.value())),
        "every rendered datum carries a confidence seam"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_api_graph_parity_dev() {
    parity(PolicyProfile::Dev).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_api_graph_parity_compliant() {
    parity(PolicyProfile::Compliant).await;
}
