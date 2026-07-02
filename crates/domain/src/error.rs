//! Typed domain errors. The domain never panics on constructing a value object from untrusted
//! coordinates — it returns one of these instead. `thiserror`; no `anyhow` in the domain.

/// Errors raised by pure domain constructors/services.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub enum DomainError {
    /// A confidence value was not finite or fell outside `[0.0, 1.0]`.
    #[error("confidence must be finite and within [0.0, 1.0]")]
    InvalidConfidence,
    /// A source id was empty.
    #[error("source id must be non-empty")]
    EmptySource,
    /// A source URL was empty/invalid.
    #[error("source url must be a non-empty valid reference")]
    InvalidSourceUrl,
    /// A handle was empty after normalization (trim + case-fold).
    #[error("handle must be non-empty after normalization")]
    InvalidHandle,
    /// A [`crate::SourceSpan`] had `end < start`.
    #[error("source span end ({end}) precedes start ({start})")]
    SpanOutOfOrder {
        /// The offending start byte offset.
        start: usize,
        /// The offending end byte offset.
        end: usize,
    },
    /// `record_expansion` was called after the frontier reached a terminal state.
    #[error("frontier is already terminal; no further expansion permitted")]
    FrontierAlreadyTerminal,
    /// `record_expansion` was called for a node that is not at the frontier head.
    #[error("record_expansion called for a node that is not the current frontier head")]
    UnknownNode,
    /// An edge was constructed across two tenants (tenant isolation is a type-level invariant).
    #[error("edge endpoints and the edge must all share one tenant")]
    CrossTenantEdge,
    /// A merge/canonicalization operation received an empty assertion set where one was required.
    #[error("merge set must be non-empty")]
    EmptyMergeSet,
    /// A sha256 digest was not 64 hex chars. (P3 acquisition.)
    #[error("sha256 digest must be 64 hex characters")]
    InvalidDigest,
    /// A person name was empty/whitespace-only. (P3 acquisition.)
    #[error("person name must be non-empty")]
    InvalidPersonName,
    /// A search query text was empty/whitespace-only. (P5 search.)
    #[error("query text must be non-empty")]
    EmptyQuery,
    /// A search limit was 0 or exceeded the maximum. (P5 search.)
    #[error("search limit must be within 1..=200")]
    InvalidLimit,
    /// An embedding vector was empty. (P5 search.)
    #[error("embedding must be non-empty")]
    EmptyEmbedding,
}
