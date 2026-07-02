//! Shared handler state — `Arc<dyn Port>` wired at the composition root; no port is constructed
//! inside a handler.

use std::sync::Arc;

use application::{EventBus, ScanService};

/// The axum application state (cheaply cloneable — all `Arc`).
#[derive(Clone)]
pub struct AppState {
    /// The scan use-cases (start/run/graph/report/list/health).
    pub scans: Arc<ScanService>,
    /// The event bus (SSE subscribe + history).
    pub events: Arc<dyn EventBus>,
    /// Keep-alive comment interval for SSE (seconds).
    pub keepalive_secs: u64,
}

impl AppState {
    /// Wire the state.
    #[must_use]
    pub fn new(scans: Arc<ScanService>, events: Arc<dyn EventBus>, keepalive_secs: u64) -> Self {
        Self {
            scans,
            events,
            keepalive_secs,
        }
    }
}
