//! `RecordingEventBus` must pass the shared `event_bus_contract` — the same suite the real
//! `TokioBroadcastEventBus` runs against in P6-B, so the fake cannot drift.

use testkit::RecordingEventBus;
use testkit::contracts::event_bus::event_bus_contract;

#[tokio::test]
async fn recording_event_bus_passes_contract() {
    event_bus_contract(RecordingEventBus::new).await;
}
