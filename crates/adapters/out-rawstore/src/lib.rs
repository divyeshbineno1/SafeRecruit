//! Outbound raw-capture store adapter (P0 stub). The capture-raw-first store (sha256 content
//! addressing, provenance evidence, re-parse source) arrives in P3.

/// The phase in which this adapter gains real infra dependencies.
///
/// ```
/// assert_eq!(out_rawstore::infra_arrives_in(), "P3");
/// ```
#[must_use]
pub fn infra_arrives_in() -> &'static str {
    "P3"
}
