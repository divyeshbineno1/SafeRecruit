//! Property: `FullText::slice` (the P4 span-verifier coordinate system) is byte-offset correct and
//! panic-free on arbitrary multibyte UTF-8 (emoji, Devanagari, CJK, RTL). A span on char boundaries
//! round-trips to the exact substring; any offset — on or off a boundary — never panics.

use domain::{FullText, Lang, Sha256Digest};
use proptest::prelude::*;

fn ft(s: &str) -> FullText {
    FullText {
        raw_sha256: Sha256Digest::from_bytes([0; 32]),
        full_text: s.to_string(),
        full_text_sha256: Sha256Digest::from_bytes([1; 32]),
        lang: Some(Lang("und".into())),
        byte_len: s.len() as u64,
    }
}

proptest! {
    // Every (start,end) pair drawn from the string's char boundaries slices to the exact substring.
    #[test]
    fn char_boundary_span_roundtrips(s in "\\PC{0,48}") {
        let f = ft(&s);
        let bounds: Vec<usize> = s
            .char_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(s.len()))
            .collect();
        for &start in &bounds {
            for &end in &bounds {
                if start <= end {
                    prop_assert_eq!(f.slice(start, end), Some(&s[start..end]));
                }
            }
        }
    }

    // Arbitrary offsets (often mid-codepoint) never panic; off-boundary => None; reversed => None.
    #[test]
    fn arbitrary_offsets_never_panic(s in "\\PC{0,48}", a in 0usize..64, b in 0usize..64) {
        let f = ft(&s);
        // These must not panic regardless of boundary/range.
        let _ = f.slice(a, b);
        let _ = f.slice(b, a);
        if a > b {
            prop_assert_eq!(f.slice(a, b), None, "reversed span is None");
        }
        // An off-boundary (mid-codepoint) start yields None — never a mid-codepoint slice.
        let start = a.min(s.len());
        if !s.is_char_boundary(start) {
            prop_assert_eq!(f.slice(start, s.len()), None, "off-boundary start is None");
        }
    }
}
