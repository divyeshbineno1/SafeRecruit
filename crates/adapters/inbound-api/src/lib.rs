//! Inbound HTTP/SSE API adapter (P0 stub). Locks the crate name + inward-only edge; the infra
//! dependencies (axum/tower/tower-http/tokio) arrive in P6.

/// The phase in which this adapter gains real infra dependencies.
///
/// ```
/// assert_eq!(inbound_api::infra_arrives_in(), "P6");
/// ```
#[must_use]
pub fn infra_arrives_in() -> &'static str {
    "P6"
}
