//! Coverage + losslessness over `full_text`. Losslessness is a testable invariant: every
//! non-whitespace byte of `full_text` must lie in a mapped span OR a residual span (no dropped
//! content). Counts are in NON-WHITESPACE BYTES (name kept for the §5 JSON contract, but the unit is
//! bytes to match the byte-offset span system — both counters use the same unit, so `ratio` is
//! multibyte-safe). Whitespace is ASCII-only, so a byte `>= 0x80` (any multibyte-char byte) is
//! always counted.

use crate::value::span::SourceSpan;

/// A span of `full_text` the model acknowledged but did not map to a datum (the honest remainder).
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct Residual {
    /// The residual byte span.
    pub span: SourceSpan,
}

impl Residual {
    /// Wrap a span as residual.
    #[must_use]
    pub fn new(span: SourceSpan) -> Self {
        Self { span }
    }
}

/// How much of `full_text` extraction mapped to datums. `ratio` gates a bounded re-pass.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct Coverage {
    /// Total non-whitespace bytes in `full_text`.
    pub chars_total: usize,
    /// Non-whitespace bytes covered by the union of mapped spans (overlap-merged).
    pub chars_mapped: usize,
    /// Whether the model self-reported that it extracted everything.
    pub self_reported_complete: bool,
}

impl Coverage {
    /// Mapped fraction in `[0.0, 1.0]`. Empty text is vacuously fully covered (`1.0`).
    #[must_use]
    pub fn ratio(&self) -> f64 {
        if self.chars_total == 0 {
            return 1.0;
        }
        (self.chars_mapped as f64 / self.chars_total as f64).clamp(0.0, 1.0)
    }
}

fn is_ws(b: u8) -> bool {
    b.is_ascii_whitespace()
}

fn nonws_total(full_text: &str) -> usize {
    full_text.bytes().filter(|&b| !is_ws(b)).count()
}

/// Mark the byte indices covered by `spans` (clamped to text length).
fn mark<'a>(covered: &mut [bool], spans: impl Iterator<Item = &'a SourceSpan>) {
    let len = covered.len();
    for sp in spans {
        for slot in covered
            .iter_mut()
            .take(sp.end.min(len))
            .skip(sp.start.min(len))
        {
            *slot = true;
        }
    }
}

/// Count non-whitespace bytes covered by the union of `spans`.
fn covered_nonws<'a>(full_text: &str, spans: impl Iterator<Item = &'a SourceSpan>) -> usize {
    let bytes = full_text.as_bytes();
    let mut covered = vec![false; bytes.len()];
    mark(&mut covered, spans);
    (0..bytes.len())
        .filter(|&i| covered[i] && !is_ws(bytes[i]))
        .count()
}

/// Coverage of `full_text` by the mapped datum spans (overlap-merged, non-whitespace bytes).
#[must_use]
pub fn compute_coverage(full_text: &str, mapped: &[SourceSpan], self_reported: bool) -> Coverage {
    Coverage {
        chars_total: nonws_total(full_text),
        chars_mapped: covered_nonws(full_text, mapped.iter()),
        self_reported_complete: self_reported,
    }
}

/// The number of non-whitespace bytes NOT covered by `mapped ∪ residual` — `0` iff extraction is
/// lossless (every non-whitespace byte is accounted for by a datum or an explicit residual).
#[must_use]
pub fn losslessness_gap(full_text: &str, mapped: &[SourceSpan], residual: &[Residual]) -> usize {
    let bytes = full_text.as_bytes();
    let mut covered = vec![false; bytes.len()];
    mark(&mut covered, mapped.iter());
    mark(&mut covered, residual.iter().map(|r| &r.span));
    (0..bytes.len())
        .filter(|&i| !covered[i] && !is_ws(bytes[i]))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(start: usize, end: usize) -> SourceSpan {
        SourceSpan::new(start, end, "").unwrap()
    }

    #[test]
    fn ratio_bounds_and_partial() {
        let t = "abcdef ghij"; // 10 non-ws bytes
        let cov = compute_coverage(t, &[span(0, 6)], false); // "abcdef" = 6 non-ws
        assert_eq!(cov.chars_total, 10);
        assert_eq!(cov.chars_mapped, 6);
        assert!((cov.ratio() - 0.6).abs() < 1e-9);
    }

    #[test]
    fn overlapping_mapped_not_double_counted() {
        let t = "abcdefgh";
        let cov = compute_coverage(t, &[span(0, 5), span(3, 8)], false);
        assert_eq!(cov.chars_mapped, 8, "union merges overlap");
        assert!(cov.chars_mapped <= cov.chars_total);
    }

    #[test]
    fn empty_text_is_fully_covered() {
        assert_eq!(compute_coverage("", &[], false).ratio(), 1.0);
        assert_eq!(
            compute_coverage("   \n\t ", &[], false).ratio(),
            1.0,
            "whitespace-only"
        );
    }

    #[test]
    fn losslessness_gap_zero_when_mapped_plus_residual_cover_all() {
        let t = "abc def ghi"; // non-ws: abc(3) def(3) ghi(3) = 9
        let mapped = [span(0, 3)];
        let residual = [Residual::new(span(4, 11))];
        assert_eq!(losslessness_gap(t, &mapped, &residual), 0);
        // Drop the residual -> 6 non-ws bytes unaccounted.
        assert_eq!(losslessness_gap(t, &mapped, &[]), 6);
    }

    #[test]
    fn multibyte_bytes_are_counted() {
        let t = "😀"; // 4 bytes, all >= 0x80 => all non-ws
        assert_eq!(compute_coverage(t, &[], false).chars_total, 4);
        assert_eq!(losslessness_gap(t, &[span(0, 4)], &[]), 0);
    }
}
