//! Identity resolution: scoring (range/symmetry/monotonicity), merge routing (exact -> auto,
//! name-only -> never auto), and reversible canonicalization (lowest-UUIDv7, cycle-safe).

use domain::{
    AssertionId, Confidence, DecidingFeatures, FellegiSunterScorer, IdentityFeatures,
    IdentityScorer, MatchWeights, MergeRouting, MergeThresholds, PersonId, SameAs, TenantId,
    canonicalize, route, unmerge,
};
use proptest::prelude::*;
use testkit::FakeScorer;
use testkit::contracts::identity_scorer::identity_scorer_contract;
use uuid::Uuid;

fn pid(n: u128) -> PersonId {
    PersonId(Uuid::from_u128(n))
}
fn feat(build: impl FnOnce(&mut IdentityFeatures)) -> IdentityFeatures {
    let mut f = IdentityFeatures::default();
    build(&mut f);
    f
}
fn thresholds() -> MergeThresholds {
    MergeThresholds::new(Confidence::clamp(0.5), Confidence::clamp(0.9))
}
fn same_as(id: u128, left: PersonId, right: PersonId) -> SameAs {
    SameAs {
        id: AssertionId(Uuid::from_u128(id)),
        tenant: TenantId(Uuid::from_u128(9999)),
        left,
        right,
        deciding_features: DecidingFeatures::default(),
        confidence: Confidence::certain(),
        provenance: testkit::sample_provenance(),
        routing: MergeRouting::AutoMerge,
    }
}

// ---- scoring / routing unit ----

#[test]
fn exact_email_routes_auto_merge() {
    let a = feat(|f| f.email = Some("ada@x.test".to_string()));
    let b = feat(|f| f.email = Some("ADA@x.test".to_string())); // case-insensitive
    assert_eq!(
        route(&a, &b, &FellegiSunterScorer::default(), &thresholds()),
        MergeRouting::AutoMerge
    );
}

#[test]
fn exact_verified_handle_routes_auto() {
    let a = feat(|f| f.verified_handle = Some("ada".to_string()));
    let b = feat(|f| f.verified_handle = Some("ada".to_string()));
    assert_eq!(
        route(&a, &b, &FellegiSunterScorer::default(), &thresholds()),
        MergeRouting::AutoMerge
    );
}

#[test]
fn name_only_identical_never_auto_merge() {
    for freq in [0.05_f64, 0.5, 0.95] {
        let a = feat(|f| {
            f.name = Some("John Smith".to_string());
            f.name_frequency = freq;
        });
        let b = a.clone();
        let routing = route(&a, &b, &FellegiSunterScorer::default(), &thresholds());
        assert_ne!(
            routing,
            MergeRouting::AutoMerge,
            "name-only must never auto-merge (freq {freq})"
        );
    }
}

#[test]
fn blank_exact_key_never_auto_merges() {
    // A blank/whitespace key (Some("") / Some("  ")) is a MISSING key, not an exact-key match —
    // otherwise two people with no real key auto-merge (the §2 wrong-person risk).
    for blank in ["", "   "] {
        let a = feat(|f| f.email = Some(blank.to_string()));
        let b = feat(|f| f.email = Some(blank.to_string()));
        assert!(
            !a.shares_exact_key(&b),
            "blank key must not count as an exact key"
        );
        assert_ne!(
            route(&a, &b, &FellegiSunterScorer::default(), &thresholds()),
            MergeRouting::AutoMerge,
            "blank email `{blank:?}` must not auto-merge"
        );
    }
    // A real key still auto-merges.
    let real = feat(|f| f.email = Some("real@x.test".to_string()));
    assert_eq!(
        route(&real, &real, &FellegiSunterScorer::default(), &thresholds()),
        MergeRouting::AutoMerge
    );
}

#[test]
fn ambiguous_band_routes_review_required() {
    // Name match at low frequency scores into [review_low, auto) with no exact key -> Review.
    let a = feat(|f| {
        f.name = Some("Ada Lovelace".to_string());
        f.name_frequency = 0.1;
    });
    let b = a.clone();
    assert_eq!(
        route(&a, &b, &FellegiSunterScorer::default(), &thresholds()),
        MergeRouting::ReviewRequired
    );
}

#[test]
fn below_band_routes_no_merge() {
    // A very common name (heavily down-weighted) with nothing else scores below review_low.
    let a = feat(|f| {
        f.name = Some("John Smith".to_string());
        f.name_frequency = 0.98;
    });
    let b = a.clone();
    assert_eq!(
        route(&a, &b, &FellegiSunterScorer::default(), &thresholds()),
        MergeRouting::NoMerge
    );
}

#[test]
fn score_symmetric_and_within_unit_interval() {
    let s = FellegiSunterScorer::default();
    let a = feat(|f| {
        f.name = Some("Ada".to_string());
        f.email = Some("ada@x.test".to_string());
    });
    let b = feat(|f| f.name = Some("Ada".to_string()));
    let ab = s.score(&a, &b).value();
    let ba = s.score(&b, &a).value();
    assert_eq!(ab, ba);
    assert!((0.0..=1.0).contains(&ab));
}

#[test]
fn scorer_contract_real_and_fake() {
    identity_scorer_contract(FellegiSunterScorer::default);
    identity_scorer_contract(|| FakeScorer);
}

#[test]
fn thresholds_order_and_score_value_accessors() {
    // review_low > auto is swapped so the invariant holds.
    let t = MergeThresholds::new(Confidence::clamp(0.9), Confidence::clamp(0.5));
    assert!(t.review_low <= t.auto);
    assert_eq!(t.review_low.value(), 0.5);
    assert_eq!(t.auto.value(), 0.9);

    // Explicit-weights constructor + IdentityScore::value accessor.
    let scorer = FellegiSunterScorer::new(MatchWeights::default());
    let a = feat(|f| f.email = Some("x@y.test".to_string()));
    let score = scorer.score(&a, &a);
    assert!((0.0..=1.0).contains(&score.value()));
}

// ---- merge / canonicalization unit ----

#[test]
fn canonical_pick_is_lowest_uuidv7() {
    let (p1, p2, p3) = (pid(1), pid(2), pid(3));
    let map = canonicalize(&[same_as(10, p3, p1), same_as(11, p2, p3)]);
    // All three resolve to the lowest id (p1).
    assert_eq!(map[&p1], p1);
    assert_eq!(map[&p2], p1);
    assert_eq!(map[&p3], p1);
}

#[test]
fn transitive_chain_resolves_to_one_root() {
    let (a, b, c, d) = (pid(5), pid(6), pid(7), pid(8));
    let map = canonicalize(&[same_as(1, a, b), same_as(2, b, c), same_as(3, c, d)]);
    for n in [a, b, c, d] {
        assert_eq!(map[&n], a, "whole chain canonicalizes to the min");
    }
}

#[test]
fn cycle_a_b_c_a_terminates_and_resolves() {
    let (a, b, c) = (pid(3), pid(1), pid(2)); // min is b (id 1)
    let map = canonicalize(&[same_as(1, a, b), same_as(2, b, c), same_as(3, c, a)]);
    for n in [a, b, c] {
        assert_eq!(map[&n], b, "cycle resolves to the lowest id and terminates");
    }
}

#[test]
fn unmerge_recomputes_canonical_losslessly() {
    let (a, b, c) = (pid(1), pid(2), pid(3));
    let all = vec![same_as(10, a, b), same_as(11, b, c)];
    // Before: all merged to a.
    let before = canonicalize(&all);
    assert_eq!(before[&c], a);
    // Drop the b-c link: c becomes its own root again; a-b stay merged.
    let reduced = unmerge(&all, AssertionId(Uuid::from_u128(11)));
    let after = canonicalize(&reduced);
    assert_eq!(after[&a], a);
    assert_eq!(after[&b], a);
    // c no longer appears in any assertion -> it is a singleton (absent from the map = own root).
    assert_eq!(
        after.get(&c).copied().unwrap_or(c),
        c,
        "c splits back out losslessly"
    );
}

// ---- properties ----

fn any_features() -> impl Strategy<Value = IdentityFeatures> {
    (
        prop::option::of("[a-z]{1,5}@[a-z]{1,5}"),
        prop::option::of("[a-z]{1,6}"),
        prop::option::of("[a-z ]{1,8}"),
        0.0f64..1.0,
        prop::collection::btree_set(1u128..20, 0..5),
    )
        .prop_map(|(email, handle, name, freq, nbrs)| {
            let mut f = IdentityFeatures {
                email,
                verified_handle: handle,
                name,
                name_frequency: freq,
                ..Default::default()
            };
            f.neighbors = nbrs.into_iter().map(pid).collect();
            f
        })
}

proptest! {
    #[test]
    fn prop_score_in_unit_interval(a in any_features(), b in any_features()) {
        let s = FellegiSunterScorer::default().score(&a, &b).value();
        prop_assert!((0.0..=1.0).contains(&s));
    }

    #[test]
    fn prop_score_symmetric(a in any_features(), b in any_features()) {
        let scorer = FellegiSunterScorer::default();
        prop_assert_eq!(scorer.score(&a, &b).value(), scorer.score(&b, &a).value());
    }

    #[test]
    fn prop_score_monotonic(name in "[a-z]{1,6}", freq in 0.0f64..1.0, email in "[a-z]{1,5}@[a-z]{1,5}") {
        let scorer = FellegiSunterScorer::default();
        let base = |e: Option<String>| feat(|f| {
            f.name = Some(name.clone());
            f.name_frequency = freq;
            f.email = e;
        });
        let low = scorer.score(&base(None), &base(None)).value();
        let high = scorer.score(&base(Some(email.clone())), &base(Some(email.clone()))).value();
        prop_assert!(high + 1e-9 >= low, "adding a matching email must not lower the score");
    }

    #[test]
    fn prop_name_only_never_auto_merge(name in "[a-z ]{1,10}", freq in 0.0f64..1.0) {
        // Name-only features (no exact keys) can never auto-merge, at any frequency.
        let a = feat(|f| { f.name = Some(name.clone()); f.name_frequency = freq; });
        let b = a.clone();
        let routing = route(&a, &b, &FellegiSunterScorer::default(), &thresholds());
        prop_assert_ne!(routing, MergeRouting::AutoMerge);
    }

    #[test]
    fn prop_blank_keys_never_auto_merge(name in "[a-z ]{0,10}", blanks in prop::collection::vec(" {0,3}", 3..4)) {
        // Even with all three "exact keys" populated with blank/whitespace strings, no auto-merge.
        let mk = || feat(|f| {
            f.email = Some(blanks[0].clone());
            f.phone = Some(blanks[1].clone());
            f.verified_handle = Some(blanks[2].clone());
            f.name = Some(name.clone());
        });
        let routing = route(&mk(), &mk(), &FellegiSunterScorer::default(), &thresholds());
        prop_assert_ne!(routing, MergeRouting::AutoMerge);
    }

    #[test]
    fn prop_canonicalize_idempotent(links in prop::collection::vec((1u128..12, 1u128..12), 0..12)) {
        let assertions: Vec<SameAs> = links
            .iter()
            .enumerate()
            .filter(|(_, (l, r))| l != r)
            .map(|(i, (l, r))| same_as(100 + i as u128, pid(*l), pid(*r)))
            .collect();
        let m1 = canonicalize(&assertions);
        // Re-express every node -> its root as a fresh assertion set and re-canonicalize.
        let relinked: Vec<SameAs> = m1
            .iter()
            .filter(|(node, root)| node != root)
            .enumerate()
            .map(|(i, (node, root))| same_as(500 + i as u128, *node, *root))
            .collect();
        let m2 = canonicalize(&relinked);
        for (node, root) in &m1 {
            if node != root {
                prop_assert_eq!(m2.get(node), Some(root));
            }
        }
    }

    #[test]
    fn prop_unmerge_is_reversible(links in prop::collection::vec((1u128..12, 1u128..12), 1..12), drop_ix in 0usize..12) {
        let assertions: Vec<SameAs> = links
            .iter()
            .enumerate()
            .filter(|(_, (l, r))| l != r)
            .map(|(i, (l, r))| same_as(200 + i as u128, pid(*l), pid(*r)))
            .collect();
        prop_assume!(!assertions.is_empty());
        let drop_id = assertions[drop_ix % assertions.len()].id;
        let via_unmerge = canonicalize(&unmerge(&assertions, drop_id));
        let manual: Vec<SameAs> = assertions.iter().filter(|a| a.id != drop_id).cloned().collect();
        let via_manual = canonicalize(&manual);
        // Unmerge is exactly a set-difference: recomputing from the reduced set is well-defined.
        prop_assert_eq!(via_unmerge, via_manual);
    }
}
