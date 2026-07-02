//! The SSE frame encoder: a `Sequenced<ScanEvent>` -> `id: <seq>\nevent: <Kind>\ndata: <json>\n\n`.

use application::Sequenced;
use axum::response::sse::Event;
use domain::ScanEvent;

/// Encode one sequenced event as an SSE frame (`.id(seq)` drives `Last-Event-ID` resume).
pub fn encode(item: Sequenced<ScanEvent>) -> Event {
    let ev = Event::default()
        .id(item.seq.to_string())
        .event(item.event.kind());
    // json_data serializes the payload; ScanEvent serialization is total, so this never fails, but
    // degrade to a non-silent comment rather than panic if it ever did.
    ev.json_data(&item.event)
        .unwrap_or_else(|_| Event::default().comment("event-encode-error"))
}
