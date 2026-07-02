//! The shared `EventBus` port contract — run against BOTH `RecordingEventBus` (fake) and the real
//! `TokioBroadcastEventBus` (P6-B) so the fake cannot drift. It encodes the phase invariants:
//! per-scan sequences are gapless + strictly increasing from 1; `history(after)` filters; `subscribe`
//! replays every buffered event with `seq > after`, in order, ending on the terminal `ScanStopped`;
//! reconnect (`after = k`) yields exactly `(k+1..)` with no loss/dup/reorder; multiple subscribers
//! fan out identically; and scans are isolated (each has its own 1-based sequence and buffer).
//!
//! Discipline: publish a whole scan FIRST, then subscribe — the replay path both adapters share.
//! The real bus additionally live-tails a subscribe-before-publish; that is covered by its own SSE
//! integration tests, not here.

use application::{EventBus, Sequenced};
use domain::{Depth, PolicyProfile, ScanEvent, ScanId, ScanStopReason, TenantId, Timestamp};
use futures::StreamExt;
use time::macros::datetime;
use uuid::Uuid;

fn ts() -> Timestamp {
    Timestamp::new(datetime!(2020-01-01 00:00:00 UTC))
}

fn scan_id(n: u128) -> ScanId {
    ScanId(Uuid::from_u128(n))
}

fn started(scan: ScanId) -> ScanEvent {
    ScanEvent::ScanStarted {
        scan_id: scan,
        tenant_id: TenantId(Uuid::from_u128(0xada)),
        name: "Ada".to_string(),
        depth: Depth(1),
        sources: Vec::new(),
        profile: PolicyProfile::Dev,
        occurred_at: ts(),
    }
}

fn expanded(scan: ScanId) -> ScanEvent {
    ScanEvent::NodeExpanded {
        scan_id: scan,
        person_id: domain::PersonId(Uuid::from_u128(1)),
        canonical_id: domain::PersonId(Uuid::from_u128(1)),
        depth: Depth(0),
        neighbors: Vec::new(),
        discovered_neighbors: 0,
        budget_spent: 1,
        budget_total: 10,
        occurred_at: ts(),
    }
}

fn stopped(scan: ScanId) -> ScanEvent {
    ScanEvent::ScanStopped {
        scan_id: scan,
        reason: ScanStopReason::Completed,
        expanded_count: 1,
        depth_reached: Depth(0),
        occurred_at: ts(),
    }
}

async fn drain<B: EventBus>(
    bus: &B,
    scan: ScanId,
    after: Option<u64>,
) -> Vec<Sequenced<ScanEvent>> {
    bus.subscribe(scan, after)
        .map(|r| r.expect("stream item"))
        .collect()
        .await
}

/// Run the full suite against any `EventBus` implementation.
pub async fn event_bus_contract<B: EventBus>(make: impl Fn() -> B) {
    let bus = make();
    let scan = scan_id(1);

    // 1. publish returns a gapless, strictly-increasing per-scan sequence from 1.
    let s1 = bus.publish(started(scan)).await.expect("publish");
    let s2 = bus.publish(expanded(scan)).await.expect("publish");
    let s3 = bus.publish(stopped(scan)).await.expect("publish");
    assert_eq!((s1, s2, s3), (1, 2, 3), "per-scan seqs are 1,2,3");

    // 2. history(None) = all in seq order; history(after) filters.
    let all = bus.history(scan, None).await.expect("history");
    assert_eq!(all.len(), 3);
    assert!(
        all.windows(2).all(|w| w[0].seq < w[1].seq),
        "history is seq-ordered"
    );
    let after1: Vec<u64> = bus
        .history(scan, Some(1))
        .await
        .expect("history")
        .iter()
        .map(|s| s.seq)
        .collect();
    assert_eq!(after1, vec![2, 3], "history(after) filters to seq > after");

    // 3. subscribe replays every buffered event in order, ending on the terminal.
    let replay = drain(&bus, scan, None).await;
    assert_eq!(replay.len(), 3);
    assert_eq!(
        replay.iter().map(|s| s.seq).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert!(
        replay.last().expect("terminal").event.is_terminal(),
        "the stream ends on ScanStopped"
    );

    // 4. reconnect: subscribe(after = k) yields exactly (k+1..) — no loss, no dup, no reorder.
    let resumed: Vec<u64> = drain(&bus, scan, Some(1))
        .await
        .iter()
        .map(|s| s.seq)
        .collect();
    assert_eq!(resumed, vec![2, 3], "reconnect resumes exactly after k");

    // 5. multiple subscribers fan out identically.
    let a: Vec<u64> = drain(&bus, scan, None)
        .await
        .iter()
        .map(|s| s.seq)
        .collect();
    let b: Vec<u64> = drain(&bus, scan, None)
        .await
        .iter()
        .map(|s| s.seq)
        .collect();
    assert_eq!(a, b, "multi-subscriber fan-out is identical");

    // 6. scans are isolated: each has its own 1-based sequence + buffer.
    let scan2 = scan_id(2);
    let t1 = bus.publish(started(scan2)).await.expect("publish");
    assert_eq!(t1, 1, "a second scan starts its own sequence at 1");
    assert_eq!(
        bus.history(scan, None).await.expect("history").len(),
        3,
        "scan 1 is unaffected by scan 2"
    );
    assert_eq!(bus.history(scan2, None).await.expect("history").len(), 1);
}
