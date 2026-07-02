//! Property tests for the P5 search determinism invariants: rrf_fuse is byte-reproducible + list-
//! permutation-invariant, its output is a total order, facet normalization is idempotent, and the
//! whole pure path is multibyte-safe. These back the golden's stability.

use domain::{
    CanonicalPersonId, PersonId, RankSignal, RankedItem, RankedList, RrfK, normalize_facet,
    rrf_fuse,
};
use proptest::prelude::*;

fn id(n: u128) -> CanonicalPersonId {
    CanonicalPersonId(PersonId(uuid::Uuid::from_u128(n)))
}

/// A ranked list from `(id, rank)` pairs (ids deduped, ranks made 1-based + strictly increasing per
/// list so the list is well-formed).
fn ranked_list(signal: RankSignal, pairs: Vec<(u8, u16)>) -> RankedList {
    let mut seen = std::collections::BTreeSet::new();
    let mut items = Vec::new();
    let mut rank = 1u32;
    for (i, _) in pairs {
        if seen.insert(i) {
            items.push(RankedItem {
                id: id(u128::from(i)),
                rank,
            });
            rank += 1;
        }
    }
    RankedList { signal, items }
}

proptest! {
    // Same input + same k -> byte-identical serialized output.
    #[test]
    fn prop_rrf_deterministic(
        lex in proptest::collection::vec((0u8..20, 0u16..100), 0..12),
        vec_ in proptest::collection::vec((0u8..20, 0u16..100), 0..12),
        k in 1u32..=1000,
    ) {
        let lists = [ranked_list(RankSignal::Lexical, lex), ranked_list(RankSignal::Vector, vec_)];
        let a = rrf_fuse(&lists, RrfK(k));
        let b = rrf_fuse(&lists, RrfK(k));
        prop_assert_eq!(&a, &b);
        prop_assert_eq!(serde_json::to_vec(&a).unwrap(), serde_json::to_vec(&b).unwrap());
    }

    // Fusing [A, B] equals fusing [B, A] (RRF is order-insensitive across lists).
    #[test]
    fn prop_rrf_permutation_invariant(
        lex in proptest::collection::vec((0u8..20, 0u16..100), 0..12),
        vec_ in proptest::collection::vec((0u8..20, 0u16..100), 0..12),
        k in 1u32..=1000,
    ) {
        let l = ranked_list(RankSignal::Lexical, lex);
        let v = ranked_list(RankSignal::Vector, vec_);
        prop_assert_eq!(rrf_fuse(&[l.clone(), v.clone()], RrfK(k)), rrf_fuse(&[v, l], RrfK(k)));
    }

    // The fused output is a TOTAL order: adjacent hits are strictly ordered by (score DESC, id ASC).
    #[test]
    fn prop_fused_order_total(
        lex in proptest::collection::vec((0u8..30, 0u16..100), 0..15),
        vec_ in proptest::collection::vec((0u8..30, 0u16..100), 0..15),
    ) {
        let fused = rrf_fuse(
            &[ranked_list(RankSignal::Lexical, lex), ranked_list(RankSignal::Vector, vec_)],
            RrfK(60),
        );
        for w in fused.windows(2) {
            let (a, b) = (&w[0], &w[1]);
            // score DESC then id ASC; distinct ids => no two adjacent hits are equal.
            let ordered = a.rrf_score > b.rrf_score
                || (a.rrf_score == b.rrf_score && a.id < b.id);
            prop_assert!(ordered, "not a total order at {a:?} vs {b:?}");
        }
    }

    // normalize_facet is idempotent for any input.
    #[test]
    fn prop_facet_normalize_idempotent(s in "\\PC{0,64}") {
        let once = normalize_facet(&s);
        let twice = normalize_facet(once.as_str());
        prop_assert_eq!(once, twice);
    }

    // normalize_facet never panics on arbitrary (incl. multibyte) UTF-8.
    #[test]
    fn prop_multibyte_safe(s in "\\PC{0,64}") {
        let _ = normalize_facet(&s);
    }
}
