//! Dual-profile behaviour of the P6 ScanService over the seeded Ada cohort: under `dev` associate
//! expansion runs (NodeExpanded per node + a persisted report per node, Completed); under
//! `compliant` expansion is gated with an EXPLICIT `ScanStopped{PolicyGated}` and the associates are
//! drawn-but-unexpanded boundary nodes. Recording seams (events, provenance, audit, persisted
//! reports) are ON in BOTH profiles.

mod scan_common;

use std::collections::BTreeSet;
use std::sync::Arc;

use application::{
    Actor, PersonGraphRepo, ProfileGate, RepoError, ReportRepo, ReportVersion, ScanCommand,
    ScanError, ScanRepo, ScanService,
};
use async_trait::async_trait;
use domain::{
    Clock, Confidence, Depth, Edge, EdgeId, IdGenerator, PersonId, PolicyProfile, Relation,
    ScanBudget, ScanEvent, ScanId, ScanOutcome, ScanStopReason, SourceId, StoppedReason, TenantId,
    Timestamp, ValidInterval,
};
use scan_common::harness;
use testkit::{
    AdaFixture, InMemoryAccessLog, InMemoryPersonGraphRepo, InMemoryReportRepo, InMemoryScanRepo,
    PersonBuilder, RecordingEventBus, SeqIdGenerator, TestClock, sample_provenance,
};
use time::macros::datetime;

fn count(events: &[ScanEvent], f: impl Fn(&ScanEvent) -> bool) -> usize {
    events.iter().filter(|e| f(e)).count()
}

/// A ReportRepo whose `put` always fails — to prove the run() error-terminal seam.
struct FailingReportRepo;

#[async_trait]
impl ReportRepo for FailingReportRepo {
    async fn put(&self, _r: &ReportVersion) -> Result<(), RepoError> {
        Err(RepoError::Unavailable("boom".to_string()))
    }
    async fn latest(
        &self,
        _t: TenantId,
        _s: ScanId,
        _p: PersonId,
    ) -> Result<Option<ReportVersion>, RepoError> {
        Ok(None)
    }
    async fn exists(&self, _t: TenantId, _s: ScanId, _p: PersonId) -> Result<bool, RepoError> {
        Ok(false)
    }
}

#[tokio::test]
async fn dev_expands_the_whole_cohort_and_reports_each() {
    let h = harness(PolicyProfile::Dev).await;
    let (scan_id, outcome) = h.run().await;

    assert_eq!(outcome, ScanOutcome::Completed, "dev drains to completion");

    let evs = h.bus.recorded();
    assert_eq!(
        count(&evs, |e| matches!(e, ScanEvent::ScanStarted { .. })),
        1
    );
    assert_eq!(
        count(&evs, |e| matches!(e, ScanEvent::NodeExpanded { .. })),
        5,
        "candidate + 4 associates expanded"
    );
    assert_eq!(
        count(&evs, |e| matches!(e, ScanEvent::ReportReady { .. })),
        5,
        "a persisted report per materialized person"
    );
    // exactly one terminal, and it is Completed.
    let stopped: Vec<&ScanEvent> = evs
        .iter()
        .filter(|e| matches!(e, ScanEvent::ScanStopped { .. }))
        .collect();
    assert_eq!(stopped.len(), 1);
    assert!(matches!(
        stopped[0],
        ScanEvent::ScanStopped {
            reason: ScanStopReason::Completed,
            expanded_count: 5,
            ..
        }
    ));

    // ada's NodeExpanded discovered 4 associates, all READY (to be expanded), none boundary.
    let ada_expand = evs
        .iter()
        .find_map(|e| match e {
            ScanEvent::NodeExpanded {
                person_id,
                neighbors,
                discovered_neighbors,
                ..
            } if *person_id == h.fixture.ada_id() => Some((neighbors, *discovered_neighbors)),
            _ => None,
        })
        .expect("ada NodeExpanded");
    assert_eq!(ada_expand.1, 4);
    assert!(
        ada_expand.0.iter().all(|n| !n.boundary),
        "under dev the associates are expanded, not boundary"
    );

    // report_ready_from_repo: the ReportReady {report_id, version} equals ReportRepo::latest, and the
    // green ring == ReportRepo::exists.
    for e in &evs {
        if let ScanEvent::ReportReady {
            person_id,
            report_id,
            version,
            ..
        } = e
        {
            let latest = h
                .reports
                .latest(h.fixture.tenant, scan_id, *person_id)
                .await
                .unwrap()
                .expect("a persisted report_version row");
            assert_eq!(latest.report_id, *report_id);
            assert_eq!(latest.version, *version);
            assert!(
                h.reports
                    .exists(h.fixture.tenant, scan_id, *person_id)
                    .await
                    .unwrap(),
                "green ring == exists"
            );
        }
    }

    // the scan record was flipped to Stopped with the terminal reason + a snapshot watermark.
    let rec = h
        .scans_record(scan_id)
        .await
        .expect("scan record persisted");
    assert!(matches!(
        rec.stopped_reason,
        Some(ScanStopReason::Completed)
    ));
    assert!(rec.snapshot_at_seq > 0, "watermark set to the terminal seq");
}

#[tokio::test]
async fn compliant_gates_expansion_with_an_explicit_non_silent_stop() {
    let h = harness(PolicyProfile::Compliant).await;
    let (_scan_id, outcome) = h.run().await;

    assert!(
        matches!(
            outcome,
            ScanOutcome::Stopped(StoppedReason::AssociateExpansionGated { .. })
        ),
        "compliant gates recursion"
    );

    let evs = h.bus.recorded();
    assert_eq!(
        count(&evs, |e| matches!(e, ScanEvent::NodeExpanded { .. })),
        1,
        "only the candidate is expanded (no NodeExpanded past depth 0)"
    );

    // the single NodeExpanded draws the 4 associates as BOUNDARY (drawn-but-unexpanded).
    let ada_expand = evs
        .iter()
        .find_map(|e| match e {
            ScanEvent::NodeExpanded {
                neighbors,
                discovered_neighbors,
                ..
            } => Some((neighbors, *discovered_neighbors)),
            _ => None,
        })
        .expect("ada NodeExpanded");
    assert_eq!(ada_expand.1, 4);
    assert!(
        ada_expand.0.iter().all(|n| n.boundary),
        "gated associates are boundary nodes"
    );

    // the terminal is an EXPLICIT PolicyGated{associate_expansion} — never a silent stop.
    let stop = evs
        .iter()
        .find_map(|e| match e {
            ScanEvent::ScanStopped { reason, .. } => Some(reason.clone()),
            _ => None,
        })
        .expect("terminal");
    match stop {
        ScanStopReason::PolicyGated { rail, profile, .. } => {
            assert_eq!(rail, "associate_expansion");
            assert_eq!(profile, PolicyProfile::Compliant);
        }
        other => panic!("expected PolicyGated, got {other:?}"),
    }

    // recording seam ON under compliant too: a report was still rendered + persisted for the candidate.
    assert!(
        h.reports
            .exists(h.fixture.tenant, _scan_id, h.fixture.ada_id())
            .await
            .unwrap(),
        "the candidate is still reported under compliant"
    );
}

#[tokio::test]
async fn run_emits_an_error_terminal_when_orchestration_fails() {
    // A mid-scan failure (report persistence blows up) must STILL close the stream with an explicit
    // ScanStopped{Error} and flip the record stopped — never a silent stop / stuck-Running row.
    let clock: Arc<dyn Clock> = Arc::new(TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC)));
    let repo_ids: Arc<dyn IdGenerator> =
        Arc::new(SeqIdGenerator::starting_at(1_700_000_000_000, 0));
    let svc_ids: Arc<dyn IdGenerator> = Arc::new(SeqIdGenerator::starting_at(1_600_000_000_000, 0));
    let graph = Arc::new(InMemoryPersonGraphRepo::new(clock.clone(), repo_ids));
    let fixture = AdaFixture::build();
    graph
        .upsert_person(fixture.tenant, &fixture.ada, &sample_provenance())
        .await
        .unwrap();

    let bus = Arc::new(RecordingEventBus::new());
    let scans = Arc::new(InMemoryScanRepo::new());
    let svc = ScanService::new(
        graph,
        scans.clone(),
        Arc::new(FailingReportRepo),
        bus.clone(),
        Arc::new(ProfileGate::dev()),
        Arc::new(InMemoryAccessLog::new()),
        clock,
        svc_ids,
    );
    let cmd = ScanCommand {
        tenant: fixture.tenant,
        root: fixture.ada_id(),
        name: "Ada".to_string(),
        depth: Depth(0),
        budget: ScanBudget(10),
        sources: vec![SourceId::new("public_web").unwrap()],
        actor: Actor::new("recruiter"),
    };
    let scan_id = svc.start(&cmd).await.unwrap();
    let err = svc.run(scan_id, &cmd).await.unwrap_err();
    assert!(
        matches!(err, ScanError::Repo(_)),
        "the original error surfaces"
    );

    let evs = bus.recorded();
    assert!(
        matches!(
            evs.last(),
            Some(ScanEvent::ScanStopped {
                reason: ScanStopReason::Error { .. },
                ..
            })
        ),
        "the stream is closed with an explicit Error terminal, never a silent stop"
    );
    let rec = scans
        .get(fixture.tenant, scan_id)
        .await
        .unwrap()
        .expect("record");
    assert!(
        matches!(rec.stopped_reason, Some(ScanStopReason::Error { .. })),
        "the record is flipped Stopped{{Error}}, not stuck Running"
    );
}

#[tokio::test]
async fn graph_includes_the_depth_cap_boundary_layer() {
    // Regression (P6-C review): a chain Ada->B->C scanned at depth 1 expands Ada+B and DRAWS C as a
    // boundary node at depth 2. GET /graph must include C (drawn-but-unexpanded, promotable), never
    // silently truncate the depth-cap boundary layer. The star fixture never exercises this.
    let clock: Arc<dyn Clock> = Arc::new(TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC)));
    let repo_ids: Arc<dyn IdGenerator> =
        Arc::new(SeqIdGenerator::starting_at(1_700_000_000_000, 0));
    let svc_ids: Arc<dyn IdGenerator> = Arc::new(SeqIdGenerator::starting_at(1_600_000_000_000, 0));
    let graph = Arc::new(InMemoryPersonGraphRepo::new(clock.clone(), repo_ids));
    let tenant = TenantId(uuid::Uuid::from_u128(0x7));
    let (ada, b, c) = (
        PersonId(uuid::Uuid::from_u128(1)),
        PersonId(uuid::Uuid::from_u128(2)),
        PersonId(uuid::Uuid::from_u128(3)),
    );
    let prov = sample_provenance();
    for (id, name) in [(ada, "Ada"), (b, "B"), (c, "C")] {
        let p = PersonBuilder::new(id, tenant).display_name(name).build();
        graph.upsert_person(tenant, &p, &prov).await.unwrap();
    }
    let edge = |eid: u128, s: PersonId, d: PersonId| {
        let sp = PersonBuilder::new(s, tenant).build();
        let dp = PersonBuilder::new(d, tenant).build();
        Edge::connect(
            EdgeId(uuid::Uuid::from_u128(eid)),
            &sp,
            &dp,
            Relation::Tagged,
            true,
            Confidence::certain(),
            sample_provenance(),
            None,
            ValidInterval {
                from: Timestamp::new(datetime!(2020-01-01 00:00:00 UTC)),
                to: None,
            },
        )
        .unwrap()
    };
    graph.add_edge(tenant, &edge(0x10, ada, b)).await.unwrap();
    graph.add_edge(tenant, &edge(0x11, b, c)).await.unwrap();

    let svc = ScanService::new(
        graph,
        Arc::new(InMemoryScanRepo::new()),
        Arc::new(InMemoryReportRepo::new()),
        Arc::new(RecordingEventBus::new()),
        Arc::new(ProfileGate::dev()),
        Arc::new(InMemoryAccessLog::new()),
        clock,
        svc_ids,
    );
    let cmd = ScanCommand {
        tenant,
        root: ada,
        name: "Ada".to_string(),
        depth: Depth(1),
        budget: ScanBudget(100),
        sources: vec![SourceId::new("public_web").unwrap()],
        actor: Actor::new("r"),
    };
    let scan_id = svc.start(&cmd).await.unwrap();
    let outcome = svc.run(scan_id, &cmd).await.unwrap();
    assert!(
        matches!(
            outcome,
            ScanOutcome::Stopped(StoppedReason::DepthReached { .. })
        ),
        "depth-capped"
    );

    let (g, _) = svc.graph(tenant, scan_id, &Actor::new("r")).await.unwrap();
    let ids: BTreeSet<PersonId> = g.nodes.iter().map(|n| n.person_id).collect();
    assert_eq!(g.nodes.len(), 3, "Ada + B (expanded) + C (boundary)");
    assert!(
        ids.contains(&c),
        "the depth-cap boundary node C is NOT truncated"
    );
    let cn = g.nodes.iter().find(|n| n.person_id == c).unwrap();
    assert!(
        cn.boundary && cn.report.is_none(),
        "C is drawn-but-unexpanded (boundary, no report)"
    );
    let bn = g.nodes.iter().find(|n| n.person_id == b).unwrap();
    assert!(
        !bn.boundary && bn.report.is_some(),
        "B was expanded (reported, not boundary)"
    );
}

// A tiny accessor kept out of the shared harness (needs ScanRepo in scope only here).
impl scan_common::Harness {
    async fn scans_record(&self, scan_id: domain::ScanId) -> Option<application::ScanRecord> {
        self.scans.get(self.fixture.tenant, scan_id).await.unwrap()
    }
}
