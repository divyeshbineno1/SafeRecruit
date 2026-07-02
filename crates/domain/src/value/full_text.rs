//! `FullText` — the normalized, content-complete UTF-8 projection of a raw blob, with a BYTE-offset
//! coordinate system. P4's span verifier slices `full_text` by `SourceSpan{start,end}` byte offsets,
//! so `slice()` is panic-free (returns `None` off a char boundary or out of range) — never indexes
//! mid-codepoint. The normalization itself (dom_smoothie) is an adapter concern; this is just the
//! immutable result + its content addresses.

use crate::value::sha256::Sha256Digest;

/// A detected language, held as an ISO-639-ish code string (detection uses `whatlang` in the
/// adapter; the domain only carries the label).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize)]
pub struct Lang(pub String);

/// The normalized full-text projection of a raw capture.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct FullText {
    /// The raw blob this text was projected from.
    pub raw_sha256: Sha256Digest,
    /// The normalized UTF-8 text (content-complete; boilerplate stripped upstream).
    pub full_text: String,
    /// Content address of `full_text` itself.
    pub full_text_sha256: Sha256Digest,
    /// Detected language, if any.
    pub lang: Option<Lang>,
    /// `full_text.len()` in bytes (the coordinate space).
    pub byte_len: u64,
}

impl FullText {
    /// Panic-free byte-offset slice used by the P4 span verifier: `None` if `start..end` is out of
    /// range or lands off a UTF-8 char boundary; otherwise the exact substring (the span's `quote`).
    #[must_use]
    pub fn slice(&self, start: usize, end: usize) -> Option<&str> {
        if start > end {
            return None;
        }
        self.full_text.get(start..end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ft(text: &str) -> FullText {
        FullText {
            raw_sha256: Sha256Digest::from_bytes([0; 32]),
            full_text: text.to_string(),
            full_text_sha256: Sha256Digest::from_bytes([1; 32]),
            lang: Some(Lang("en".into())),
            byte_len: text.len() as u64,
        }
    }

    #[test]
    fn slice_valid_and_boundary_safe() {
        // "नमस्ते 😀 Ada": multibyte Devanagari + emoji.
        let t = "नमस्ते 😀 Ada";
        let f = ft(t);
        // A valid span on char boundaries returns the exact quote.
        let ada_start = t.find("Ada").unwrap();
        assert_eq!(f.slice(ada_start, ada_start + 3), Some("Ada"));
        // Off-boundary (mid-codepoint) => None, never a panic.
        assert_eq!(f.slice(1, 2), None);
        // Out of range => None.
        assert_eq!(f.slice(0, t.len() + 1), None);
        // Reversed => None.
        assert_eq!(f.slice(5, 2), None);
    }
}
