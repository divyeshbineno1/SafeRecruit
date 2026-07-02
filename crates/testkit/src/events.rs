//! `RecordingEventBus` — the in-memory `EventBus` fake. Append-only, per-scan monotonic sequence
//! (mirrors the recording-seam-always-on semantics of `InMemoryAccessLog`), plus a `recorded()`
//! accessor for ordered assertions. `subscribe` REPLAYS the buffered events with `seq > after` then
//! completes — the loss-free live-tail behaviour is the real `TokioBroadcastEventBus`'s job (P6-B);
//! this fake is for synchronous publish-then-assert tests. Both pass the shared `event_bus_contract`.

use std::collections::BTreeMap;
use std::sync::Mutex;

use application::{EventBus, EventBusError, Seq, Sequenced};
use async_trait::async_trait;
use domain::{ScanEvent, ScanId};
use futures::stream::{self, BoxStream, StreamExt};
use uuid::Uuid;

#[derive(Default)]
struct Inner {
    /// Every event in global publish order (for `recorded()`).
    global: Vec<ScanEvent>,
    /// Per-scan ordered buffers with 1-based per-scan sequences.
    buffers: BTreeMap<Uuid, Vec<Sequenced<ScanEvent>>>,
}

/// An append-only, per-scan-sequenced recording event bus.
#[derive(Default)]
pub struct RecordingEventBus {
    inner: Mutex<Inner>,
}

impl RecordingEventBus {
    /// A fresh empty bus.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Every event published, in global order (single-scan tests: exactly that scan's stream).
    #[must_use]
    pub fn recorded(&self) -> Vec<ScanEvent> {
        self.inner.lock().expect("event bus").global.clone()
    }

    /// The buffered, sequenced events for one scan.
    #[must_use]
    pub fn events_for(&self, scan: ScanId) -> Vec<Sequenced<ScanEvent>> {
        self.inner
            .lock()
            .expect("event bus")
            .buffers
            .get(&scan.0)
            .cloned()
            .unwrap_or_default()
    }

    fn buffered_after(&self, scan: ScanId, after: Option<Seq>) -> Vec<Sequenced<ScanEvent>> {
        self.inner
            .lock()
            .expect("event bus")
            .buffers
            .get(&scan.0)
            .map(|b| {
                b.iter()
                    .filter(|s| after.is_none_or(|a| s.seq > a))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[async_trait]
impl EventBus for RecordingEventBus {
    async fn publish(&self, ev: ScanEvent) -> Result<Seq, EventBusError> {
        let mut inner = self.inner.lock().expect("event bus");
        inner.global.push(ev.clone());
        let buf = inner.buffers.entry(ev.scan_id().0).or_default();
        let seq = buf.len() as Seq + 1;
        buf.push(Sequenced { seq, event: ev });
        Ok(seq)
    }

    async fn history(
        &self,
        scan: ScanId,
        after: Option<Seq>,
    ) -> Result<Vec<Sequenced<ScanEvent>>, EventBusError> {
        Ok(self.buffered_after(scan, after))
    }

    fn subscribe(
        &self,
        scan: ScanId,
        after: Option<Seq>,
    ) -> BoxStream<'static, Result<Sequenced<ScanEvent>, EventBusError>> {
        // Replay the buffered snapshot (seq > after); the fake does not live-tail.
        let snapshot = self.buffered_after(scan, after);
        stream::iter(snapshot.into_iter().map(Ok)).boxed()
    }
}
