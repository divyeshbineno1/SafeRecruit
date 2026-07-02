//! Property tests for the P4 pure-domain enrichment invariants: byte-indexed span verification never
//! panics on arbitrary/multibyte text, coverage stays bounded, dedup is order-independent, and
//! losslessness holds. These back the golden graph's determinism.

use std::collections::BTreeMap;

use domain::value::datum::Field;
use domain::value::span::SourceSpan;
use domain::{
    Coverage, DedupKey, FuzzyTolerance, Residual, SubjectKey, compute_coverage, dedup_key,
    losslessness_gap, rebase_span, verify_span,
};
use proptest::prelude::*;

proptest! {
    // verify_span must NEVER panic — for arbitrary text + arbitrary (start,end) + arbitrary quote,
    // including offsets that land mid-codepoint or out of range.
    #[test]
    fn verify_span_never_panics(text in "\\PC{0,64}", a in 0usize..80, b in 0usize..80, quote in "\\PC{0,16}") {
        let (start, end) = (a.min(b), a.max(b));
        let span = SourceSpan::new(start, end, quote).unwrap();
        // Both exact and lenient tolerances; the call returning at all proves panic-freedom.
        let _ = verify_span(&text, &span, &FuzzyTolerance::exact());
        let _ = verify_span(&text, &span, &FuzzyTolerance::lenient());
    }

    // A span carved from the text at char boundaries verifies Exact.
    #[test]
    fn char_boundary_span_verifies_exact(text in "\\PC{1,64}") {
        let bounds: Vec<usize> = text.char_indices().map(|(i, _)| i).chain(std::iter::once(text.len())).collect();
        for w in bounds.windows(2) {
            let (s, e) = (w[0], w[1]);
            let quote = &text[s..e];
            let span = SourceSpan::new(s, e, quote).unwrap();
            prop_assert_eq!(verify_span(&text, &span, &FuzzyTolerance::exact()), domain::SpanVerdict::Exact);
        }
    }

    // Coverage ratio is bounded and chars_mapped <= chars_total for any spans.
    #[test]
    fn coverage_ratio_is_bounded(text in "\\PC{0,64}", spans in proptest::collection::vec((0usize..80, 0usize..80), 0..8)) {
        let mapped: Vec<SourceSpan> = spans.iter().map(|&(a, b)| SourceSpan::new(a.min(b), a.max(b), "").unwrap()).collect();
        let cov: Coverage = compute_coverage(&text, &mapped, false);
        prop_assert!((0.0..=1.0).contains(&cov.ratio()));
        prop_assert!(cov.chars_mapped <= cov.chars_total);
    }

    // Covering [0, len) with a single mapped span leaves zero losslessness gap.
    #[test]
    fn full_span_is_lossless(text in "\\PC{0,64}") {
        let all = SourceSpan::new(0, text.len(), "").unwrap();
        prop_assert_eq!(losslessness_gap(&text, &[all], &[]), 0);
    }

    // Splitting the whole text between a mapped span and a residual span is also lossless.
    #[test]
    fn mapped_plus_residual_is_lossless(text in "\\PC{1,64}", cut in 0usize..64) {
        let cut = text.char_indices().map(|(i, _)| i).chain(std::iter::once(text.len()))
            .min_by_key(|&i| (i as i64 - cut as i64).abs()).unwrap();
        let mapped = [SourceSpan::new(0, cut, "").unwrap()];
        let residual = [Residual::new(SourceSpan::new(cut, text.len(), "").unwrap())];
        prop_assert_eq!(losslessness_gap(&text, &mapped, &residual), 0);
    }

    // dedup is order-independent: shuffling the input yields the identical BTreeMap. The stored VALUE
    // is the SAME normalization the key is built from, so two raw values that collapse to one key
    // carry identical values and last-write-wins cannot make the maps differ by order.
    #[test]
    fn dedup_is_order_independent(values in proptest::collection::vec("\\PC{0,8}", 0..12)) {
        let subject = SubjectKey("linkedin:ada".into());
        let norm = |v: &str| v.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
        let build = |order: &[String]| -> BTreeMap<DedupKey, String> {
            order.iter().map(|v| (dedup_key(&subject, &Field::Skill, v), norm(v))).collect()
        };
        let forward = build(&values);
        let mut rev = values.clone();
        rev.reverse();
        prop_assert_eq!(forward, build(&rev));
    }

    // rebase preserves the quote and shifts both offsets by the base.
    #[test]
    fn rebase_shifts_and_preserves(a in 0usize..1000, len in 0usize..50, base in 0usize..100_000, quote in "\\PC{0,16}") {
        let local = SourceSpan::new(a, a + len, quote.clone()).unwrap();
        let g = rebase_span(&local, base);
        prop_assert_eq!(g.start, a + base);
        prop_assert_eq!(g.end, a + len + base);
        prop_assert_eq!(g.quote, quote);
    }
}
