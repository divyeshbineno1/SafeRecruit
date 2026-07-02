//! Byte-indexed span verification — the single most important determinism trap in P4. The LLM emits
//! a `quote` + byte offsets into P3's `full_text`; we verify the quote actually lives there. This is
//! panic-free (`str::get`, never `full_text[..]`) so multibyte OSINT text (emoji/Devanagari/CJK)
//! cannot crash the verifier, and deterministic so the golden graph is reproducible.
//!
//! NB: NFC normalization is NOT applied here — the domain's dep allowlist forbids
//! `unicode-normalization`, and P3's `full_text` is already in a pinned normalized form. The fuzzy
//! budget is whitespace-collapse + a bounded edit distance; NFC pre-normalization, if ever needed,
//! is an adapter-side concern. (`FuzzyTolerance::nfc` is retained for that caller contract.)

use crate::value::span::SourceSpan;

/// How loose a quote match may be before it is treated as fabricated.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct FuzzyTolerance {
    /// Maximum edit distance (chars) after normalization; `0` = exact only.
    pub max_edits: u32,
    /// Collapse runs of whitespace before comparing.
    pub normalize_ws: bool,
    /// Requested NFC normalization (applied caller-side; see module note).
    pub nfc: bool,
}

impl FuzzyTolerance {
    /// Exact-match only.
    #[must_use]
    pub const fn exact() -> Self {
        Self {
            max_edits: 0,
            normalize_ws: false,
            nfc: false,
        }
    }

    /// A lenient default: whitespace-insensitive with a small edit budget.
    #[must_use]
    pub const fn lenient() -> Self {
        Self {
            max_edits: 8,
            normalize_ws: true,
            nfc: true,
        }
    }
}

/// The outcome of verifying a quote against `full_text` at a byte span.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", tag = "verdict")]
pub enum SpanVerdict {
    /// The byte slice equals the quote exactly.
    Exact,
    /// The byte slice matches within the fuzzy budget.
    Fuzzy {
        /// Post-normalization edit distance.
        distance: u32,
    },
    /// Out of range, off a char boundary, or beyond the fuzzy budget — a fabricated/mis-located quote.
    NotFound,
}

/// Verify `span.quote` against `full_text[span.start..span.end]`. Panic-free (byte-safe) and
/// deterministic. `NotFound` on an out-of-range or non-char-boundary span (never a panic).
#[must_use]
pub fn verify_span(full_text: &str, span: &SourceSpan, tol: &FuzzyTolerance) -> SpanVerdict {
    // str::get returns None for out-of-range OR non-char-boundary offsets — never panics.
    let Some(slice) = full_text.get(span.start..span.end) else {
        return SpanVerdict::NotFound;
    };
    if slice == span.quote {
        return SpanVerdict::Exact;
    }
    let (a, b) = if tol.normalize_ws {
        (collapse_ws(slice), collapse_ws(&span.quote))
    } else {
        (slice.to_string(), span.quote.clone())
    };
    if a == b {
        return SpanVerdict::Fuzzy { distance: 0 };
    }
    match bounded_levenshtein(&a, &b, tol.max_edits) {
        Some(distance) => SpanVerdict::Fuzzy { distance },
        None => SpanVerdict::NotFound,
    }
}

/// Rebase a chunk-relative span onto global `full_text` coordinates: a pure add of the chunk's byte
/// base. Rebasing in Rust (not model-side) because LLMs are unreliable at arithmetic. Uses
/// `saturating_add` so an adversarial LLM offset near `usize::MAX` cannot panic (overflow/wrap) —
/// saturation is monotonic, so `start <= end` is preserved, and an out-of-range result is then
/// rejected cleanly by `verify_span` (`get -> None -> NotFound`), never a crash.
#[must_use]
pub fn rebase_span(local: &SourceSpan, global_offset_base: usize) -> SourceSpan {
    SourceSpan::new(
        local.start.saturating_add(global_offset_base),
        local.end.saturating_add(global_offset_base),
        local.quote.clone(),
    )
    .expect("saturating_add preserves start <= end")
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Char-based Levenshtein with an early-exit cap; `None` if the distance exceeds `max`.
fn bounded_levenshtein(a: &str, b: &str, max: u32) -> Option<u32> {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    // Length difference is a lower bound on the edit distance.
    if a.len().abs_diff(b.len()) as u32 > max {
        return None;
    }
    let mut prev: Vec<u32> = (0..=b.len() as u32).collect();
    for (i, &ca) in a.iter().enumerate() {
        let mut cur = vec![0u32; b.len() + 1];
        cur[0] = i as u32 + 1;
        let mut row_min = cur[0];
        for (j, &cb) in b.iter().enumerate() {
            let cost = u32::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
            row_min = row_min.min(cur[j + 1]);
        }
        if row_min > max {
            return None; // no cell in this row can still finish within budget
        }
        prev = cur;
    }
    let dist = prev[b.len()];
    (dist <= max).then_some(dist)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(start: usize, end: usize, quote: &str) -> SourceSpan {
        SourceSpan::new(start, end, quote).unwrap()
    }

    #[test]
    fn exact_match() {
        let t = "Ada Lovelace was a mathematician";
        assert_eq!(
            verify_span(t, &span(0, 12, "Ada Lovelace"), &FuzzyTolerance::exact()),
            SpanVerdict::Exact
        );
    }

    #[test]
    fn fuzzy_whitespace() {
        let t = "Ada   Lovelace";
        // The quote collapses whitespace to match.
        let v = verify_span(
            t,
            &span(0, t.len(), "Ada Lovelace"),
            &FuzzyTolerance::lenient(),
        );
        assert_eq!(v, SpanVerdict::Fuzzy { distance: 0 });
    }

    #[test]
    fn fuzzy_edit_distance() {
        let t = "mathematician";
        let v = verify_span(
            t,
            &span(0, t.len(), "mathematicain"),
            &FuzzyTolerance::lenient(),
        );
        assert!(matches!(v, SpanVerdict::Fuzzy { distance } if distance <= 2));
    }

    #[test]
    fn fabricated_quote_is_not_found() {
        let t = "Ada Lovelace";
        assert_eq!(
            verify_span(t, &span(0, 12, "Charles Babbage"), &FuzzyTolerance::exact()),
            SpanVerdict::NotFound
        );
    }

    #[test]
    fn non_char_boundary_returns_not_found_never_panics() {
        // "नमस्ते" — a span landing mid-codepoint must return NotFound, not panic.
        let t = "नमस्ते Ada";
        assert_eq!(
            verify_span(t, &span(1, 2, "x"), &FuzzyTolerance::exact()),
            SpanVerdict::NotFound
        );
        assert_eq!(
            verify_span(t, &span(0, 9999, "x"), &FuzzyTolerance::exact()),
            SpanVerdict::NotFound
        );
    }

    #[test]
    fn multibyte_exact_span() {
        let t = "नमस्ते 😀 Ada";
        let start = t.find("Ada").unwrap();
        assert_eq!(
            verify_span(t, &span(start, start + 3, "Ada"), &FuzzyTolerance::exact()),
            SpanVerdict::Exact
        );
        let emoji = t.find('😀').unwrap();
        assert_eq!(
            verify_span(
                t,
                &span(emoji, emoji + '😀'.len_utf8(), "😀"),
                &FuzzyTolerance::exact()
            ),
            SpanVerdict::Exact
        );
    }

    #[test]
    fn rebase_adds_base_and_preserves_quote() {
        let local = span(3, 7, "Love");
        let g = rebase_span(&local, 100);
        assert_eq!((g.start, g.end), (103, 107));
        assert_eq!(g.quote, "Love");
    }

    #[test]
    fn rebase_saturates_on_adversarial_offset_no_panic() {
        // An offset near usize::MAX must saturate (start <= end preserved), never panic.
        let g = rebase_span(&span(10, usize::MAX, "x"), 5);
        assert!(g.start <= g.end);
        assert_eq!(g.end, usize::MAX);
        // The out-of-range span is then rejected cleanly, not crashed.
        assert_eq!(
            verify_span("short", &g, &FuzzyTolerance::exact()),
            SpanVerdict::NotFound
        );
    }
}
