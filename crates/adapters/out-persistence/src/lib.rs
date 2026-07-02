//! Outbound persistence adapters (P0 stub). The Postgres bitemporal store + person-graph
//! (sqlx/pgvector) arrive in P2.

/// The phase in which this adapter gains real infra dependencies.
///
/// ```
/// assert_eq!(out_persistence::infra_arrives_in(), "P2");
/// ```
#[must_use]
pub fn infra_arrives_in() -> &'static str {
    "P2"
}
