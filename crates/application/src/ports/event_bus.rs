//! The `EventBus` async driven port — decouples the pure scan orchestration from every consumer
//! (SSE handler, CLI recorder, tests): "the UI reflects processes". The replay buffer is the source
//! of truth; a broadcast channel (in the real adapter) is only a wakeup. Two adapters implement it:
//! `RecordingEventBus` (testkit fake) and `TokioBroadcastEventBus` (P6-B). Both pass one shared
//! `event_bus_contract`.

use async_trait::async_trait;
use domain::{ScanEvent, ScanId};
use futures::stream::BoxStream;

/// A per-scan monotonic sequence number assigned at publish time (gapless, total-ordered within a
/// scan). Backs the SSE `id:` / `Last-Event-ID` resume cursor.
pub type Seq = u64;

/// An event tagged with its assigned sequence.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Sequenced<T> {
    /// The per-scan monotonic sequence.
    pub seq: Seq,
    /// The event payload.
    pub event: T,
}

/// An event-bus failure (ACL-flattened — no adapter type leaks inward).
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EventBusError {
    /// The bus was closed.
    #[error("event bus closed")]
    Closed,
    /// A backend failure, message flattened at the adapter boundary.
    #[error("event bus backend error: {0}")]
    Backend(String),
}

/// A boxed, owned stream of sequenced events (replay-then-live), completing after the terminal event.
pub type EventStream = BoxStream<'static, Result<Sequenced<ScanEvent>, EventBusError>>;

/// The ordered, per-scan, replayable event stream.
#[async_trait]
pub trait EventBus: Send + Sync {
    /// Assign the next per-scan monotonic seq, append to the ordered buffer, and wake subscribers.
    /// Returns the assigned seq.
    async fn publish(&self, ev: ScanEvent) -> Result<Seq, EventBusError>;

    /// The buffered events for `scan` with `seq > after` (all if `after` is `None`), in seq order.
    async fn history(
        &self,
        scan: ScanId,
        after: Option<Seq>,
    ) -> Result<Vec<Sequenced<ScanEvent>>, EventBusError>;

    /// Replay every buffered event with `seq > after`, then live-tail; the stream completes after
    /// the terminal `ScanStopped`. Loss-free: a slow subscriber recovers missed events from the
    /// buffer (the real adapter), never a silent gap.
    fn subscribe(&self, scan: ScanId, after: Option<Seq>) -> EventStream;
}
