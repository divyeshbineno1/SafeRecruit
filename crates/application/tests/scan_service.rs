//! Dual-profile behaviour of the P6 ScanService over the seeded Ada cohort: under `dev` associate
//! expansion runs (NodeExpanded per node + a persisted report per node, Completed); under
//! `compliant` expansion is gated with an EXPLICIT `ScanStopped{PolicyGated}` and the associates are
//! drawn-but-unexpanded boundary nodes. Recording seams (events, provenance, audit, persisted
//! reports) are ON in BOTH profiles.

mod scan_common;

use application::ReportRepo;
use domain::{PolicyProfile, ScanEvent, ScanOutcome, ScanStopReason, StoppedReason};
use scan_common::harness;

fn count(events: &[ScanEvent], f: impl Fn(&ScanEvent) -> bool) -> usize {
    events.iter().filter(|e| f(e)).count()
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

// A tiny accessor kept out of the shared harness (needs ScanRepo in scope only here).
impl scan_common::Harness {
    async fn scans_record(&self, scan_id: domain::ScanId) -> Option<application::ScanRecord> {
        use application::ScanRepo;
        self.scans.get(self.fixture.tenant, scan_id).await.unwrap()
    }
}
