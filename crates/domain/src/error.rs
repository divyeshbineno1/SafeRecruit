//! Typed domain errors. The domain never panics on constructing a value object from untrusted
//! coordinates — it returns one of these instead.

/// Errors raised by pure domain constructors/services.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub enum DomainError {
    /// A [`crate::SourceSpan`] was constructed with `end < start`.
    #[error("invalid source span: end ({end}) precedes start ({start})")]
    InvalidSpan { start: usize, end: usize },
}
