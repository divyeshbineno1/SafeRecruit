//! Typed application-layer errors for the acquisition ports. ACL-flattened (`Transport(String)`)
//! so no infra type (`reqwest::Error`, `scraper::Html`, `std::io::Error`, …) crosses inward.
//! NB: these are for MISCONFIG / programming faults; ordinary *absence* is NOT an error — it is a
//! first-class `domain::Unavailable` outcome on `SearchOutcome`/`FetchOutcome`.

/// A connector failed for a reason that is NOT "the source was unavailable" (which is a value, not
/// an error). Reserved for misconfiguration, an unusable target, or a policy-denied capability.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AcquisitionError {
    /// The connector is misconfigured (e.g. `SEARXNG_URL` unset, or SearXNG returned HTML with
    /// `format=json` requested — a limiter/JSON-off misconfig that must fail loudly).
    #[error("acquisition misconfigured: {0}")]
    Misconfigured(String),
    /// The fetch/search target was invalid (unparseable URL, empty query).
    #[error("invalid acquisition target: {0}")]
    InvalidTarget(String),
    /// The active policy profile denied this capability (e.g. a bypass request under `compliant`).
    #[error("policy denied acquisition capability: {0}")]
    PolicyDenied(String),
    /// An ACL-flattened transport fault that is not classifiable as a source Unavailable.
    #[error("acquisition transport error: {0}")]
    Transport(String),
}

/// A `RawStore` operation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RawStoreError {
    /// An I/O fault (ACL-flattened; no `std::io::Error` leaks).
    #[error("raw store io error: {0}")]
    Io(String),
    /// A stored blob's bytes did not match its content address (integrity failure).
    #[error("raw store integrity error: stored bytes do not match digest {0}")]
    Corrupt(String),
    /// The `dev` profile refused a production RawStore root / real-data marker (P0 fail-safe reused).
    #[error("dev profile refuses a production raw-store root")]
    DevRefusesProdRoot,
}
