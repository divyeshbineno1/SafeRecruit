//! `TokioBroadcastEventBus` — the replay-buffer-is-truth, broadcast-is-only-a-wakeup design.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use application::{EventBus, EventBusError, EventStream, Seq, Sequenced};
use async_trait::async_trait;
use domain::{ScanEvent, ScanId};
use futures::stream::StreamExt;
use tokio::sync::broadcast;
use uuid::Uuid;

/// Default per-scan replay-buffer cap (events beyond it are evicted oldest-first; a reconnect whose
/// cursor predates the retained window is surfaced as a `Resync` control frame by the SSE handler,
/// never a silent gap).
pub const DEFAULT_BUFFER_CAP: usize = 8192;

/// The broadcast wakeup channel capacity. Small is fine: the value carries no data (subscribers
/// re-read the buffer), so a `Lagged` only means "re-read now", never a lost event.
const WAKEUP_CAPACITY: usize = 64;

/// One scan's ordered buffer + wakeup channel + monotonic seq.
struct ScanChannel {
    buffer: VecDeque<Sequenced<ScanEvent>>,
    next_seq: Seq,
    tx: broadcast::Sender<()>,
    terminated: bool,
}

impl ScanChannel {
    fn new() -> Self {
        Self {
            buffer: VecDeque::new(),
            next_seq: 1,
            tx: broadcast::channel(WAKEUP_CAPACITY).0,
            terminated: false,
        }
    }
}

/// The production event bus.
#[derive(Clone)]
pub struct TokioBroadcastEventBus {
    scans: Arc<Mutex<BTreeMap<Uuid, ScanChannel>>>,
    buffer_cap: usize,
}

impl Default for TokioBroadcastEventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl TokioBroadcastEventBus {
    /// A bus with the default per-scan buffer cap.
    #[must_use]
    pub fn new() -> Self {
        Self::with_buffer_cap(DEFAULT_BUFFER_CAP)
    }

    /// A bus with an explicit per-scan buffer cap (tests use a small cap to exercise eviction).
    #[must_use]
    pub fn with_buffer_cap(buffer_cap: usize) -> Self {
        Self {
            scans: Arc::new(Mutex::new(BTreeMap::new())),
            buffer_cap: buffer_cap.max(1),
        }
    }

    fn buffered_after(&self, scan: Uuid, after: Option<Seq>) -> Vec<Sequenced<ScanEvent>> {
        let map = self.scans.lock().expect("event bus");
        map.get(&scan)
            .map(|c| {
                c.buffer
                    .iter()
                    .filter(|s| after.is_none_or(|a| s.seq > a))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[async_trait]
impl EventBus for TokioBroadcastEventBus {
    async fn publish(&self, ev: ScanEvent) -> Result<Seq, EventBusError> {
        let mut map = self.scans.lock().expect("event bus");
        let cap = self.buffer_cap;
        let chan = map.entry(ev.scan_id().0).or_insert_with(ScanChannel::new);
        let seq = chan.next_seq;
        chan.next_seq += 1;
        if ev.is_terminal() {
            chan.terminated = true;
        }
        chan.buffer.push_back(Sequenced { seq, event: ev });
        while chan.buffer.len() > cap {
            chan.buffer.pop_front();
        }
        // best-effort wakeup: no receivers (or a full channel) is fine — subscribers re-read the buffer.
        let _ = chan.tx.send(());
        Ok(seq)
    }

    async fn history(
        &self,
        scan: ScanId,
        after: Option<Seq>,
    ) -> Result<Vec<Sequenced<ScanEvent>>, EventBusError> {
        Ok(self.buffered_after(scan.0, after))
    }

    fn subscribe(&self, scan: ScanId, after: Option<Seq>) -> EventStream {
        let scans = self.scans.clone();
        let scan_uuid = scan.0;

        // Subscribe to the wakeup BEFORE the first drain so no publish between drain and recv is
        // missed (the receiver captures every wakeup from this point on).
        let mut rx = {
            let mut map = scans.lock().expect("event bus");
            map.entry(scan_uuid)
                .or_insert_with(ScanChannel::new)
                .tx
                .subscribe()
        };
        let mut cursor = after.unwrap_or(0);

        async_stream::stream! {
            loop {
                // Drain everything buffered past the cursor (replay on the first pass, tail after).
                // The buffer is the source of truth, so a broadcast Lagged never loses data.
                let (items, terminated) = {
                    let map = scans.lock().expect("event bus");
                    match map.get(&scan_uuid) {
                        Some(c) => (
                            c.buffer
                                .iter()
                                .filter(|s| s.seq > cursor)
                                .cloned()
                                .collect::<Vec<_>>(),
                            c.terminated,
                        ),
                        None => (Vec::new(), false),
                    }
                };
                let mut hit_terminal = false;
                for item in items {
                    cursor = item.seq;
                    hit_terminal = item.event.is_terminal();
                    yield Ok(item);
                    if hit_terminal {
                        break;
                    }
                }
                if hit_terminal {
                    return; // exactly one terminal closes the stream
                }
                if terminated {
                    return; // scan is over (terminal evicted from a tiny buffer) — nothing more comes
                }
                match rx.recv().await {
                    Ok(()) => continue,                                    // new data -> re-drain
                    Err(broadcast::error::RecvError::Lagged(_)) => continue, // re-read buffer, no loss
                    Err(broadcast::error::RecvError::Closed) => return,    // bus dropped
                }
            }
        }
        .boxed()
    }
}
