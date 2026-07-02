//! Dual-profile SSE-transcript goldens: the exact ordered `[(seq, event, data)]` sequence the P7 UI
//! will render is the one these snapshots lock. Under `dev` the transcript ends `ScanStopped{Completed}`
//! with the whole cohort expanded; under `compliant` it ends `ScanStopped{PolicyGated{associate_expansion}}`
//! with no NodeExpanded past depth 0. Byte-stable under the injected Clock/IdGenerator seams.

mod scan_common;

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
