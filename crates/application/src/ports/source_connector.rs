//! The `SourceConnector` async DRIVEN port (Strategy). Lives in the application layer (dyn-safe via
//! `async-trait`) — exactly like `PersonGraphRepo`/`AccessLog` (P2) and P4/P5/P6's async ports — so
//! the domain dep allowlist stays the six sync crates and `cargo xtask check-deps` fails on any
//! `async-trait`-in-domain edge. Discovery/capture return an `Unavailable` VALUE on absence, never
//! a silent empty or a raw `Err`.

use async_trait::async_trait;
use domain::{FetchContext, FetchOutcome, FetchTarget, SearchOutcome, SearchQuery, SourceKind};

use super::acquisition_errors::AcquisitionError;

/// One acquisition source behind a uniform port. Registered in a `Vec<Arc<dyn SourceConnector>>`
/// keyed by [`SourceConnector::source`].
#[async_trait]
pub trait SourceConnector: Send + Sync {
    /// The stable discriminator + registry key.
    fn source(&self) -> SourceKind;

    /// Discovery. Returns candidates OR an `Unavailable` outcome (never a silent empty). An `Err`
    /// means misconfiguration/programming fault, not absence.
    async fn search(
        &self,
        query: &SearchQuery,
        ctx: &FetchContext,
    ) -> Result<SearchOutcome, AcquisitionError>;

    /// Capture one target politely (robots + rate-limit enforced INSIDE the adapter). Returns a
    /// `Captured` or `Unavailable` outcome.
    async fn fetch(
        &self,
        target: &FetchTarget,
        ctx: &FetchContext,
    ) -> Result<FetchOutcome, AcquisitionError>;
}
