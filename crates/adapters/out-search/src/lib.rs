//! Outbound search adapters (P0 stub). Postgres FTS + pgvector hybrid search (later tantivy behind
//! the `SearchIndex` port) arrives in P5.

/// The phase in which this adapter gains real infra dependencies.
///
/// ```
/// assert_eq!(out_search::infra_arrives_in(), "P5");
/// ```
#[must_use]
pub fn infra_arrives_in() -> &'static str {
    "P5"
}
