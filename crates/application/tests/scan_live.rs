//! The LIVE acquisition→extraction→graph-write→recursion path (P6-E, AGENTS §10 S2/S3), fully
//! offline: a scripted connector + the P4 FakeEnricher drive `AcquisitionMaterializer` under
//! `ScanService` from a NAME ONLY (no explicit root). Asserts the event stream, the materialized
//! graph (provenance + spans on every extracted datum/edge), recursion into a discovered
//! associate, the dual-profile gate, and every absence path (source-unavailable terminal,
//! nobody-found, blocked fetch) — absence is explicit evidence, never a silent empty.

use std::sync::Arc;

use application::{
    AcquisitionMaterializer, Actor, MaterializeConfig, PipelineConfig, PipelineParts, PolicyGate,
    ProfileGate, ScanCommand, ScanError, ScanService, SourceConnector,
};
use domain::{
    Clock, DatumValue, Depth, FetchUnavailableReason, IdGenerator, PolicyProfile, ScanBudget,
    ScanEvent, ScanId, ScanStopReason, SourceId, UnavailableReason,
};
use testkit::{
    ADA_FULL_TEXT, FakeChunker, FakeEnricher, InMemoryAccessLog, InMemoryExtractionRepo,
    InMemoryPersonGraphRepo, InMemoryRawStore, InMemoryReportRepo, InMemoryScanRepo,
    RecordingEventBus, ScriptedConnector, ScriptedPage, SeqIdGenerator, TestClock, ada_pass_a,
    ada_pass_b, sample_drift,
};
use time::macros::datetime;

const ADA_URL: &str = "https://example.test/ada";

struct Live {
    svc: ScanService,
    bus: Arc<RecordingEventBus>,
    cmd: ScanCommand,
}

/// Wire the full live stack (scripted connector + FakeEnricher pipeline) under `profile`.
fn live(
    profile: PolicyProfile,
    script: impl FnOnce(ScriptedConnector) -> ScriptedConnector,
) -> Live {
    let clock: Arc<dyn Clock> = Arc::new(TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC)));
    let repo_ids: Arc<dyn IdGenerator> =
        Arc::new(SeqIdGenerator::starting_at(1_700_000_000_000, 0));
    let svc_ids: Arc<dyn IdGenerator> = Arc::new(SeqIdGenerator::starting_at(1_600_000_000_000, 0));
    let acq_ids: Arc<dyn IdGenerator> = Arc::new(SeqIdGenerator::starting_at(1_650_000_000_000, 0));

    let graph = Arc::new(InMemoryPersonGraphRepo::new(clock.clone(), repo_ids));
    let gate: Arc<dyn PolicyGate> = Arc::new(ProfileGate::from_profile(profile));
    let store = Arc::new(InMemoryRawStore::new());

    let connector = script(ScriptedConnector::new(store));
    let connectors: Vec<Arc<dyn SourceConnector>> = vec![Arc::new(connector)];

    // The persist owns the graph write (like Postgres): the fake writes through to the graph.
    let parts = PipelineParts {
        enricher: Arc::new(FakeEnricher::scripted(
            ada_pass_a(),
            ada_pass_b(),
            sample_drift(),
        )),
        chunker: Arc::new(FakeChunker),
        extraction: Arc::new(InMemoryExtractionRepo::new()),
        config: PipelineConfig::default(),
    };
    let materializer = Arc::new(AcquisitionMaterializer::new(
        connectors,
        graph.clone(),
        parts,
        gate.clone(),
        clock.clone(),
        acq_ids,
        MaterializeConfig::default(),
    ));

    let bus = Arc::new(RecordingEventBus::new());
    let svc = ScanService::new(
        graph.clone(),
        Arc::new(InMemoryScanRepo::new()),
        Arc::new(InMemoryReportRepo::new()),
        bus.clone(),
        gate,
        Arc::new(InMemoryAccessLog::new()),
        clock,
        svc_ids,
        materializer,
    );

    let cmd = ScanCommand {
        tenant: domain::TenantId(uuid::Uuid::from_u128(0x7E0A)),
        root: None,
        name: "Ada Lovelace".to_string(),
        depth: Depth(1),
        budget: ScanBudget(100),
        sources: vec![SourceId::new("public_web").unwrap()],
        actor: Actor::new("recruiter"),
    };

    Live { svc, bus, cmd }
}

/// The standard happy script: Ada discoverable + her page captured; Babbage findable nowhere.
fn ada_script(c: ScriptedConnector) -> ScriptedConnector {
    c.with_candidates(
        "Ada Lovelace",
        vec![("Ada Lovelace".to_string(), ADA_URL.to_string(), 0.95)],
    )
    .with_candidates("Charles Babbage", vec![])
    .with_page(
        ADA_URL,
        ScriptedPage::Body(ADA_FULL_TEXT.as_bytes().to_vec()),
    )
}

async fn run(l: &Live) -> (ScanId, ScanStopReason) {
    let scan_id = l.svc.start(&l.cmd).await.expect("start");
    let reason = l.svc.run(scan_id, &l.cmd).await.expect("run");
    (scan_id, reason)
}

fn kinds(evs: &[ScanEvent]) -> Vec<&'static str> {
    evs.iter().map(domain::ScanEvent::kind).collect()
}

#[tokio::test]
async fn a_name_only_scan_discovers_extracts_and_recurses_under_dev() {
    let l = live(PolicyProfile::Dev, ada_script);
    let (scan_id, reason) = run(&l).await;
    assert_eq!(reason, ScanStopReason::Completed);

    let evs = l.bus.recorded();
    assert_eq!(
        kinds(&evs),
        vec![
            "ScanStarted",
            "NodeExpanded", // Ada (materialized live: fetch + extract + write)
            "PersonResolved",
            "ReportReady",
            "NodeExpanded", // Charles Babbage — RECURSION into an extraction-discovered associate
            "PersonResolved",
            "ReportReady",
            "ScanStopped",
        ],
        "the frontier recursed into the associate the extraction itself discovered"
    );

    // The graph carries the extracted, span-grounded evidence.
    let (contract, _) = l
        .svc
        .graph(l.cmd.tenant, scan_id, &Actor::new("recruiter"))
        .await
        .expect("graph");
    assert_eq!(contract.nodes.len(), 2, "Ada + Babbage");
    assert_eq!(contract.edges.len(), 1, "the collaborated edge");
    let ada = &contract.nodes[0];
    assert!(
        ada.data.iter().any(|d| d.field == "employer"
            && d.source_span.is_some()
            && d.provenance.source_url.as_str() == ADA_URL),
        "extracted datums carry provenance + byte spans: {:?}",
        ada.data
    );
    assert!(
        ada.data.iter().any(|d| d.field == "profile_url"),
        "the discovered profile URL is recorded evidence"
    );
    // Babbage was searched, found nowhere -> explicit not_found capture datum (absence != clean).
    let babbage = &contract.nodes[1];
    assert!(
        babbage.data.iter().any(|d| d.field == "capture"
            && d.value == DatumValue::Unavailable(UnavailableReason::NotFound)),
        "the associate's empty discovery is explicit evidence: {:?}",
        babbage.data
    );
    assert!(
        contract
            .nodes
            .iter()
            .all(|n| n.report.is_some() && !n.boundary),
        "dev: both nodes expanded + reported"
    );
}

#[tokio::test]
async fn compliant_still_collects_the_candidate_but_gates_the_associate() {
    let l = live(PolicyProfile::Compliant, ada_script);
    let (scan_id, reason) = run(&l).await;
    assert!(
        matches!(reason, ScanStopReason::PolicyGated { ref rail, .. } if rail == "associate_expansion"),
        "{reason:?}"
    );

    let evs = l.bus.recorded();
    assert_eq!(
        kinds(&evs),
        vec![
            "ScanStarted",
            "NodeExpanded", // Ada only — Babbage drawn-but-unexpanded
            "PersonResolved",
            "ReportReady",
            "ScanStopped",
        ]
    );

    let (contract, _) = l
        .svc
        .graph(l.cmd.tenant, scan_id, &Actor::new("recruiter"))
        .await
        .expect("graph");
    assert_eq!(contract.nodes.len(), 2, "Babbage drawn as boundary");
    assert!(
        contract
            .nodes
            .iter()
            .any(|n| n.boundary && n.report.is_none()),
        "the associate is drawn-but-unexpanded, never silently dropped"
    );
    // The compliant profile redacts the protected-class datum the extraction produced.
    let ada = &contract.nodes[0];
    assert!(
        !ada.data.iter().any(|d| d.field == "religion"),
        "protected-class datum redacted under compliant: {:?}",
        ada.data
    );
}

#[tokio::test]
async fn dev_keeps_the_protected_class_datum_compliant_redacts_it() {
    let l = live(PolicyProfile::Dev, ada_script);
    let (scan_id, _) = run(&l).await;
    let (contract, _) = l
        .svc
        .graph(l.cmd.tenant, scan_id, &Actor::new("recruiter"))
        .await
        .expect("graph");
    assert!(
        contract.nodes[0].data.iter().any(|d| d.field == "religion"),
        "dev: full unrestricted capability (rails OFF)"
    );
}

#[tokio::test]
async fn an_unavailable_discovery_is_the_explicit_source_unavailable_terminal() {
    let l = live(PolicyProfile::Dev, |c| {
        c.with_search_unavailable(FetchUnavailableReason::RateLimited {
            host: "searxng.test".to_string(),
            retry_after: None,
        })
    });
    let (_scan_id, reason) = run(&l).await;
    assert_eq!(
        reason,
        ScanStopReason::SourceUnavailable {
            source: SourceId::new("public_web").unwrap(),
            // The scripted discovery attempt is provenance-tagged with its HTTP status.
            http_status: Some(503),
            note: "rate_limited".to_string(),
        }
    );
    let evs = l.bus.recorded();
    assert_eq!(kinds(&evs), vec!["ScanStarted", "ScanStopped"]);
}

#[tokio::test]
async fn a_candidate_found_nowhere_completes_with_explicit_not_found_evidence() {
    let l = live(PolicyProfile::Dev, |c| {
        c.with_candidates("Ada Lovelace", vec![])
    });
    let (scan_id, reason) = run(&l).await;
    assert_eq!(reason, ScanStopReason::Completed, "the source WORKED");

    let (contract, _) = l
        .svc
        .graph(l.cmd.tenant, scan_id, &Actor::new("recruiter"))
        .await
        .expect("graph");
    assert_eq!(contract.nodes.len(), 1);
    let root = &contract.nodes[0];
    assert!(
        root.report.is_some(),
        "an empty-but-annotated report exists"
    );
    assert!(
        root.data.iter().any(|d| d.field == "capture"
            && d.value == DatumValue::Unavailable(UnavailableReason::NotFound)),
        "absence != clean: {:?}",
        root.data
    );
}

#[tokio::test]
async fn a_blocked_fetch_leaves_the_scan_complete_with_unavailable_evidence() {
    let l = live(PolicyProfile::Dev, |c| {
        c.with_candidates(
            "Ada Lovelace",
            vec![("Ada Lovelace".to_string(), ADA_URL.to_string(), 0.95)],
        )
        .with_page(
            ADA_URL,
            ScriptedPage::Unavailable(FetchUnavailableReason::HttpStatus { status: 503 }),
        )
    });
    let (scan_id, reason) = run(&l).await;
    assert_eq!(
        reason,
        ScanStopReason::Completed,
        "one blocked page is not a terminal"
    );

    let (contract, _) = l
        .svc
        .graph(l.cmd.tenant, scan_id, &Actor::new("recruiter"))
        .await
        .expect("graph");
    let root = &contract.nodes[0];
    assert!(
        root.data
            .iter()
            .any(|d| d.field == "capture" && matches!(d.value, DatumValue::Unavailable(_))),
        "the blocked capture is explicit evidence: {:?}",
        root.data
    );
}

#[tokio::test]
async fn person_resolved_confidence_is_evidence_backed() {
    let l = live(PolicyProfile::Dev, ada_script);
    let (_scan_id, _) = run(&l).await;
    let evs = l.bus.recorded();
    let resolved: Vec<&ScanEvent> = evs
        .iter()
        .filter(|e| matches!(e, ScanEvent::PersonResolved { .. }))
        .collect();
    let ScanEvent::PersonResolved { confidence, .. } = resolved[0] else {
        unreachable!()
    };
    // Ada's golden name is the extraction's 0.98 claim (beats the 0.95 discovery candidate).
    assert!(
        (confidence.value() - 0.98).abs() < 1e-9,
        "root resolution confidence comes from the winning name evidence, got {confidence:?}"
    );
}

#[tokio::test]
async fn the_live_transcript_and_graph_are_deterministic_and_golden() {
    let l1 = live(PolicyProfile::Dev, ada_script);
    let (id1, _) = run(&l1).await;
    let l2 = live(PolicyProfile::Dev, ada_script);
    let (id2, _) = run(&l2).await;
    let t1 = serde_json::to_string_pretty(&l1.bus.events_for(id1)).unwrap();
    let t2 = serde_json::to_string_pretty(&l2.bus.events_for(id2)).unwrap();
    assert_eq!(t1, t2, "same seeds => byte-identical live transcript");

    insta::assert_json_snapshot!("ada_live_scan@dev", l1.bus.events_for(id1));
    let (contract, _) = l1
        .svc
        .graph(l1.cmd.tenant, id1, &Actor::new("recruiter"))
        .await
        .expect("graph");
    insta::assert_json_snapshot!("ada_live_graph@dev", contract);
}

#[tokio::test]
async fn a_rootless_scan_is_rejected_when_no_acquisition_is_wired() {
    // The GraphMaterializer path (the standard harness) — proves the 400 seam.
    let clock: Arc<dyn Clock> = Arc::new(TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC)));
    let ids: Arc<dyn IdGenerator> = Arc::new(SeqIdGenerator::starting_at(1_600_000_000_000, 0));
    let graph = Arc::new(InMemoryPersonGraphRepo::new(clock.clone(), ids.clone()));
    let svc = ScanService::new(
        graph,
        Arc::new(InMemoryScanRepo::new()),
        Arc::new(InMemoryReportRepo::new()),
        Arc::new(RecordingEventBus::new()),
        Arc::new(ProfileGate::dev()),
        Arc::new(InMemoryAccessLog::new()),
        clock,
        ids,
        Arc::new(application::GraphMaterializer),
    );
    let cmd = ScanCommand {
        tenant: domain::TenantId(uuid::Uuid::from_u128(7)),
        root: None,
        name: "Ada".to_string(),
        depth: Depth(0),
        budget: ScanBudget(10),
        sources: vec![SourceId::new("public_web").unwrap()],
        actor: Actor::new("r"),
    };
    let err = svc.start(&cmd).await.unwrap_err();
    assert!(matches!(err, ScanError::Invalid(_)), "{err:?}");
}

#[tokio::test]
async fn an_unknown_source_is_rejected_at_start() {
    let l = live(PolicyProfile::Dev, ada_script);
    let cmd = ScanCommand {
        sources: vec![SourceId::new("linkedin").unwrap()],
        ..l.cmd.clone()
    };
    let err = l.svc.start(&cmd).await.unwrap_err();
    assert!(matches!(err, ScanError::Invalid(_)), "{err:?}");
}
