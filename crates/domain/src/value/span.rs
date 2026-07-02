//! The byte-offset span primitive.
//!
//! Named `SourceSpan` (NOT `ByteSpan`) from the first commit so P1 extends THIS type with a
//! verbatim `quote: String` field and P4 reuses it — no rename fork of the span coordinate system
//! that P2/P3 persist. Offsets are BYTE offsets into UTF-8 source; callers MUST land them on
//! `char` boundaries (`str::char_indices`) so P4's span verifier never reintroduces the
//! multibyte-slice panic. Real slicing arrives in P4; the invariant is documented now.

use crate::error::DomainError;

/// A half-open `[start, end)` byte range into some source text.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct SourceSpan {
    /// Inclusive start byte offset (must be a UTF-8 char boundary).
    pub start: usize,
    /// Exclusive end byte offset (must be a UTF-8 char boundary), `>= start`.
    pub end: usize,
}

impl SourceSpan {
    /// Construct a span, rejecting `end < start`. Does not (yet) validate char boundaries —
    /// that check binds to concrete source text in P4.
    pub fn new(start: usize, end: usize) -> Result<Self, DomainError> {
        if end < start {
            return Err(DomainError::InvalidSpan { start, end });
        }
        Ok(Self { start, end })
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
