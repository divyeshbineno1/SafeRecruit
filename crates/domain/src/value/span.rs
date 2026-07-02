//! The byte-offset span primitive.
//!
//! Named `SourceSpan` (NOT `ByteSpan`) since P0; P1 extends it with a verbatim `quote` field (P4
//! reuses this exact type and must not declare a second one). Offsets are BYTE offsets into UTF-8
//! source; callers MUST land them on `char` boundaries (`str::char_indices`). Real slicing is P4;
//! construction validates `start <= end` now.

use crate::error::DomainError;

/// A half-open `[start, end)` byte range into some source text, plus the verbatim quoted slice.
#[derive(
    Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct SourceSpan {
    /// Inclusive start byte offset (must be a UTF-8 char boundary).
    pub start: usize,
    /// Exclusive end byte offset (must be a UTF-8 char boundary), `>= start`.
    pub end: usize,
    /// The verbatim source slice the span refers to (kept for evidence/audit).
    pub quote: String,
}

impl SourceSpan {
    /// Construct a span, rejecting `end < start`. Does not (yet) validate char boundaries against a
    /// concrete source — that binds in P4.
    pub fn new(start: usize, end: usize, quote: impl Into<String>) -> Result<Self, DomainError> {
        if end < start {
            return Err(DomainError::SpanOutOfOrder { start, end });
        }
        Ok(Self {
            start,
            end,
            quote: quote.into(),
        })
    }

    /// Length in bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.end - self.start
    }

    /// Whether the span is empty (`start == end`).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }
}
