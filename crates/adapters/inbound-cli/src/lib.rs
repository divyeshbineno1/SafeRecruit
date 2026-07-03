//! Inbound CLI presenter adapter. Renders application results for the `saferecruit` CLI. The graph
//! presenter is the CLI half of the CLI/API parity guarantee: it serializes the SHARED
//! [`GraphContract`] (produced by `application::render_graph_contract`, driven identically by
//! `ScanService::graph` for both adapters) into the EXACT bytes the axum `Json(contract)` body
//! emits, so `saferecruit graph --format json` stdout equals `GET /scans/{id}/graph` byte-for-byte.
//! A cross-adapter parity test (`inbound-api/tests/parity.rs`) locks the two presenters together.

use application::GraphContract;

/// Render a scan's graph contract as the canonical CLI JSON — the compact `serde_json` form, byte-
/// identical to the axum `Json(contract)` HTTP body (both are `serde_json` over the same value; the
/// contract's ordering is deterministic, so the bytes match). Serialization of a `GraphContract` is
/// total, so this never fails; the `null` fallback keeps the signature infallible and non-panicking.
#[must_use]
pub fn render_graph(contract: &GraphContract) -> String {
    serde_json::to_string(contract).unwrap_or_else(|_| "null".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::{PersonId, SCHEMA_VERSION, ScanId, ScanStopReason};
    use uuid::Uuid;

    #[test]
    fn render_graph_is_compact_and_round_trips() {
        // The presenter's INVARIANT (what byte-parity depends on): compact, complete, valid JSON.
        // Byte-equality with the axum handler body is locked by the cross-adapter DRIVER test
        // (inbound-api/tests/parity.rs), which drives the real router — so a switch to pretty JSON
        // on either side breaks that test, not this unit.
        let contract = GraphContract {
            schema_version: SCHEMA_VERSION,
            scan_id: ScanId(Uuid::from_u128(1)),
            root: PersonId(Uuid::from_u128(2)),
            nodes: Vec::new(),
            edges: Vec::new(),
            stopped: Some(ScanStopReason::Completed),
        };
        let rendered = render_graph(&contract);
        assert!(
            !rendered.contains('\n') && !rendered.contains("  "),
            "the canonical CLI graph JSON is compact (no pretty newlines/indent): {rendered}"
        );
        let back: GraphContract = serde_json::from_str(&rendered).expect("valid, complete JSON");
        assert_eq!(back, contract, "render_graph is a lossless serialization");
    }
}
