//! Outbound event-bus adapter — the production `EventBus` over a per-scan ordered replay buffer
//! (the source of truth) fronted by a `tokio::broadcast` "new data" wakeup. Subscribers get
//! snapshot-then-resume: on connect (or reconnect via a seq cursor) the buffered history from that
//! seq is replayed, then the stream tails live. Loss-free — a slow subscriber that lags the broadcast
//! recovers by re-reading the buffer, never a silent drop. Used by BOTH the api and cli composition
//! roots. Passes the same `event_bus_contract` the `RecordingEventBus` fake passes (anti-drift).

mod broadcast;

pub use broadcast::{DEFAULT_BUFFER_CAP, TokioBroadcastEventBus};
