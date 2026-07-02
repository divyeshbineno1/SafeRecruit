//! `TokioBroadcastEventBus` integration tests. It passes the SAME `event_bus_contract` the
//! `RecordingEventBus` fake passes (anti-drift), PLUS the live behaviours the fake cannot exercise:
//! subscribe-before-publish live tailing, loss-free delivery to a slow subscriber under a flood
//! (broadcast Lagged recovered from the buffer), and per-scan stream isolation.

use std::time::Duration;

use application::EventBus;
use domain::{Depth, PolicyProfile, ScanEvent, ScanId, ScanStopReason, TenantId};
use futures::StreamExt;
use out_events::TokioBroadcastEventBus;
use testkit::contracts::event_bus::event_bus_contract;
use time::macros::datetime;
use uuid::Uuid;

fn ts() -> domain::Timestamp {
    domain::Timestamp::new(datetime!(2020-01-01 00:00:00 UTC))
}
fn scan(n: u128) -> ScanId {
    ScanId(Uuid::from_u128(n))
}
fn started(s: ScanId) -> ScanEvent {
    ScanEvent::ScanStarted {
        scan_id: s,
        tenant_id: TenantId(Uuid::from_u128(9)),
        name: "Ada".to_string(),
        depth: Depth(1),
        sources: vec![],
        profile: PolicyProfile::Dev,
        occurred_at: ts(),
    }
}
fn node(s: ScanId, n: u128) -> ScanEvent {
    ScanEvent::NodeExpanded {
        scan_id: s,
        person_id: domain::PersonId(Uuid::from_u128(n)),
        canonical_id: domain::PersonId(Uuid::from_u128(n)),
        depth: Depth(0),
        neighbors: vec![],
        discovered_neighbors: 0,
        budget_spent: n as u32,
        budget_total: 1000,
        occurred_at: ts(),
    }
}
fn stopped(s: ScanId) -> ScanEvent {
    ScanEvent::ScanStopped {
        scan_id: s,
        reason: ScanStopReason::Completed,
        expanded_count: 1,
        depth_reached: Depth(0),
        occurred_at: ts(),
    }
}

#[tokio::test]
async fn passes_event_bus_contract() {
    // The exact suite the in-memory fake passes — anti-drift.
    event_bus_contract(TokioBroadcastEventBus::new).await;
}

#[tokio::test]
async fn live_tail_delivers_events_published_after_subscribe() {
    // The fake cannot do this: subscribe FIRST, publish AFTER — the tail must deliver everything.
    let bus = TokioBroadcastEventBus::new();
    let s = scan(1);
    let stream = bus.subscribe(s, None);

    let publisher = bus.clone();
    tokio::spawn(async move {
        publisher.publish(started(s)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
        publisher.publish(node(s, 2)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
        publisher.publish(stopped(s)).await.unwrap();
    });

    // The stream completes on the terminal.
    let seqs: Vec<u64> = stream.map(|r| r.unwrap().seq).collect().await;
    assert_eq!(
        seqs,
        vec![1, 2, 3],
        "live tail delivered every event in order"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_subscriber_loses_nothing_under_a_flood() {
    // A subscriber that reads slowly while a publisher floods > wakeup-capacity events triggers a
    // broadcast Lagged; the buffer-is-truth re-read must recover EVERY event — zero loss.
    let bus = TokioBroadcastEventBus::new();
    let s = scan(1);
    let total = 200u128;

    let publisher = bus.clone();
    let handle = tokio::spawn(async move {
        for i in 1..=total {
            publisher.publish(node(s, i)).await.unwrap();
        }
        publisher.publish(stopped(s)).await.unwrap();
    });

    let mut stream = bus.subscribe(s, None);
    let mut seqs = Vec::new();
    while let Some(item) = stream.next().await {
        seqs.push(item.unwrap().seq);
        tokio::time::sleep(Duration::from_millis(1)).await; // slow client
    }
    handle.await.unwrap();

    let expected: Vec<u64> = (1..=(total as u64 + 1)).collect();
    assert_eq!(
        seqs, expected,
        "no loss, no dup, no reorder despite a flood + slow client"
    );
}

#[tokio::test]
async fn concurrent_scans_do_not_cross_talk() {
    let bus = TokioBroadcastEventBus::new();
    let (a, b) = (scan(0xA), scan(0xB));
    // interleave two scans; each stream must carry only its own scan_id.
    bus.publish(started(a)).await.unwrap();
    bus.publish(started(b)).await.unwrap();
    bus.publish(node(a, 1)).await.unwrap();
    bus.publish(stopped(b)).await.unwrap();
    bus.publish(stopped(a)).await.unwrap();

    let a_events: Vec<ScanEvent> = bus
        .subscribe(a, None)
        .map(|r| r.unwrap().event)
        .collect()
        .await;
    assert_eq!(a_events.len(), 3);
    assert!(
        a_events.iter().all(|e| e.scan_id() == a),
        "scan A's stream carries only scan A's events"
    );
    assert!(a_events.last().unwrap().is_terminal());
}
