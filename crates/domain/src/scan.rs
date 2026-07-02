//! Scan-terminal seed. The BFS frontier itself is P1; these terminal tags exist from commit #1 so
//! "absence != clean" has a home and no future code path can silently truncate.
//!
//! These are the DOMAIN-frontier names. The P6 event layer maps `AssociateExpansionGated` ONCE (in
//! `ScanService::run`) onto the wire `ScanStopReason::PolicyGated { rail: "associate_expansion" }`.
//! The domain enum and the P6 wire enum are DELIBERATELY DISTINCT types (the wire enum is a strict
//! superset that also adds `Completed`, `SourceUnavailable`, `Error`); they are never byte-identical.

/// Why a scan stopped short of natural completion. `#[non_exhaustive]` so P1 can enrich each
/// variant with payload fields (`max_depth`/`budget`/`expanded`/`profile`) without a breaking change.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub enum StoppedReason {
    /// The scan budget was exhausted before the frontier drained.
    BudgetExhausted,
    /// The configured depth boundary was reached (neighbours drawn, not expanded).
    DepthReached,
    /// The associate-expansion rail gated further recursion (the sole rail P1 gates).
    AssociateExpansionGated,
}

/// The outcome of a scan. `Completed` means natural frontier drain ONLY — it is never conflated
/// with an early stop.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ScanOutcome {
    /// The frontier drained naturally.
    Completed,
    /// The scan stopped early for the given reason.
    Stopped(StoppedReason),
}
