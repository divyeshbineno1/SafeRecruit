//! Dual-profile SSE-transcript goldens: the exact ordered `[(seq, event, data)]` sequence the P7 UI
//! will render is the one these snapshots lock. Under `dev` the transcript ends `ScanStopped{Completed}`
//! with the whole cohort expanded; under `compliant` it ends `ScanStopped{PolicyGated{associate_expansion}}`
//! with no NodeExpanded past depth 0. Byte-stable under the injected Clock/IdGenerator seams.

mod scan_common;

use application::Actor;
use domain::PolicyProfile;
use scan_common::harness;

#[tokio::test]
async fn ada_scan_dev_transcript_golden() {
    let h = harness(PolicyProfile::Dev).await;
    let (scan_id, _) = h.run().await;
    insta::assert_json_snapshot!("ada_scan@dev", h.bus.events_for(scan_id));
}

#[tokio::test]
async fn ada_scan_compliant_transcript_golden() {
    let h = harness(PolicyProfile::Compliant).await;
    let (scan_id, _) = h.run().await;
    insta::assert_json_snapshot!("ada_scan@compliant", h.bus.events_for(scan_id));
}

#[tokio::test]
async fn ada_graph_dev_golden() {
    // Scan-integrated graph (repo-hydrated): the SAME renderer the CLI uses, so this golden IS the
    // CLI/API parity contract. Dev: the whole cohort expanded (every node has a report, none boundary).
    let h = harness(PolicyProfile::Dev).await;
    let (scan_id, _) = h.run().await;
    let (graph, snapshot_seq) = h
        .svc
        .graph(h.fixture.tenant, scan_id, &Actor::new("viewer"))
        .await
        .unwrap();
    assert!(
        graph
            .nodes
            .iter()
            .all(|n| !n.boundary && n.report.is_some()),
        "dev: every node expanded + reported, none boundary"
    );
    assert!(snapshot_seq > 0, "the watermark is the terminal seq");
    insta::assert_json_snapshot!("ada_graph@dev", graph);
}

#[tokio::test]
async fn ada_graph_compliant_golden() {
    // Compliant: candidate expanded (reported, not boundary); associates drawn-but-unexpanded
    // (boundary, no report). Provenance + confidence on every datum/edge in BOTH profiles.
    let h = harness(PolicyProfile::Compliant).await;
    let (scan_id, _) = h.run().await;
    let (graph, _seq) = h
        .svc
        .graph(h.fixture.tenant, scan_id, &Actor::new("viewer"))
        .await
        .unwrap();
    let root = graph
        .nodes
        .iter()
        .find(|n| n.person_id == h.fixture.ada_id())
        .expect("root node");
    assert!(
        !root.boundary && root.report.is_some(),
        "candidate is expanded + reported"
    );
    let boundary_nodes: Vec<_> = graph.nodes.iter().filter(|n| n.boundary).collect();
    assert_eq!(boundary_nodes.len(), 4, "4 associates drawn-but-unexpanded");
    assert!(
        boundary_nodes.iter().all(|n| n.report.is_none()),
        "boundary nodes have no report (no green ring)"
    );
    insta::assert_json_snapshot!("ada_graph@compliant", graph);
}
