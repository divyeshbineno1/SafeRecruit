//! Stream-invariant property tests over the recorded ScanService transcript. These back the
//! goldens: whatever the depth/budget, the stream is well-formed (exactly one ScanStarted first,
//! exactly one ScanStopped last, every ReportReady precedes the terminal, seqs are gapless + strictly
//! increasing from 1), and the same seeded inputs yield a byte-identical transcript.

mod scan_common;

use domain::{Depth, PolicyProfile, ScanBudget, ScanEvent};
use proptest::prelude::*;
use scan_common::harness;
use tokio::runtime::Runtime;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn stream_is_wellformed(depth in 0u16..3, budget in 1u32..8) {
        let rt = Runtime::new().unwrap();
        let seqd = rt.block_on(async {
            let h = harness(PolicyProfile::Dev).await;
            let id = h.run_with(Depth(depth), ScanBudget(budget)).await;
            h.bus.events_for(id)
        });
        let events: Vec<ScanEvent> = seqd.iter().map(|s| s.event.clone()).collect();
        let seqs: Vec<u64> = seqd.iter().map(|s| s.seq).collect();

        prop_assert!(
            matches!(events.first(), Some(ScanEvent::ScanStarted { .. })),
            "starts with ScanStarted"
        );
        prop_assert_eq!(
            events.iter().filter(|e| matches!(e, ScanEvent::ScanStarted { .. })).count(),
            1,
            "exactly one ScanStarted"
        );
        prop_assert!(
            matches!(events.last(), Some(ScanEvent::ScanStopped { .. })),
            "ends with ScanStopped"
        );
        prop_assert_eq!(
            events.iter().filter(|e| matches!(e, ScanEvent::ScanStopped { .. })).count(),
            1,
            "exactly one terminal"
        );
        let stop_idx = events
            .iter()
            .position(|e| matches!(e, ScanEvent::ScanStopped { .. }))
            .unwrap();
        prop_assert!(
            events
                .iter()
                .enumerate()
                .filter(|(_, e)| matches!(e, ScanEvent::ReportReady { .. }))
                .all(|(i, _)| i < stop_idx),
            "every ReportReady precedes the terminal"
        );
        // per-scan seqs are gapless + strictly increasing from 1.
        let expected: Vec<u64> = (1..=seqs.len() as u64).collect();
        prop_assert_eq!(seqs, expected, "seqs are 1..n with no gaps");
    }
}

#[tokio::test]
async fn transcript_is_byte_identical_across_runs() {
    async fn once() -> Vec<u8> {
        let h = harness(PolicyProfile::Dev).await;
        let (id, _) = h.run().await;
        serde_json::to_vec(&h.bus.events_for(id)).unwrap()
    }
    assert_eq!(
        once().await,
        once().await,
        "same seeded inputs => byte-identical transcript"
    );
}
