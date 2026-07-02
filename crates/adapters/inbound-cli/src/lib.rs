//! Inbound CLI presenter adapter (P0 stub). The `saferecruit scan …` presentation logic arrives
//! in P1; the composition-root binary lives in `crates/cli`.

/// The phase in which this adapter gains real presentation logic.
///
/// ```
/// assert_eq!(inbound_cli::infra_arrives_in(), "P1");
/// ```
#[must_use]
pub fn infra_arrives_in() -> &'static str {
    "P1"
}
