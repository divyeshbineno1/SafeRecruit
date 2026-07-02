//! The composition-root-facing error umbrella. Individual concerns keep their own typed errors
//! (`ConfigError`, `BootGuardError`); `AppError` unifies them for the `?` at the binary edge.

use crate::config::ConfigError;
use crate::policy::boot_guard::BootGuardError;
use crate::ports::llm::EnricherError;

/// Top-level application error surfaced to the composition roots.
#[derive(thiserror::Error, Debug)]
pub enum AppError {
    /// Configuration could not be resolved.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// The boot guard refused to start.
    #[error(transparent)]
    Boot(#[from] BootGuardError),
    /// A repository operation failed.
    #[error(transparent)]
    Repo(#[from] RepoError),
    /// The enrichment pipeline failed.
    #[error(transparent)]
    Enrichment(#[from] EnrichmentError),
}

/// The enrichment-pipeline error (P4). Distinct from `EnricherError` (a single Azure call): an
/// enricher failure resolves to an `unavailable` datum inside the pipeline and does NOT necessarily
/// bubble here; this is for pipeline-level faults (persistence, misconfiguration).
#[derive(thiserror::Error, Debug)]
#[non_exhaustive]
pub enum EnrichmentError {
    /// A single Azure call failed in a way the pipeline could not turn into an `unavailable` datum.
    #[error(transparent)]
    Enricher(#[from] EnricherError),
    /// Persisting assertions / the extraction run failed.
    #[error(transparent)]
    Repo(#[from] RepoError),
    /// The pipeline was misconfigured (e.g. no enricher wired).
    #[error("enrichment misconfigured: {0}")]
    Misconfigured(String),
}

/// The port-facing repository error. ACL-FLATTENED: no `sqlx::Error`/`serde_json::Error` is stored
/// inward — the out-persistence adapter's own error module translates infra failures INTO these
/// variants, so a raw infra type never crosses into the application/domain.
#[derive(thiserror::Error, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RepoError {
    /// A current assertion would overlap an existing golden valid-time slice (btree_gist EXCLUDE).
    #[error("current assertion overlaps an existing golden slice")]
    ExclusionConflict,
    /// The dev profile was pointed at a datastore tagged compliant/prod.
    #[error("dev profile refuses a prod datastore")]
    DevRefusesProdDatastore,
    /// The datastore is unavailable/unreachable.
    #[error("datastore unavailable: {0}")]
    Unavailable(String),
    /// A serialization conflict (retryable).
    #[error("serialization conflict, retryable")]
    SerializationConflict,
    /// The requested row/entity was not found.
    #[error("not found")]
    NotFound,
    /// A `value_json`/row mapping failed.
    #[error("value mapping failed: {0}")]
    Mapping(String),
}
