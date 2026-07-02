//! Contract every `IdentityScorer` must satisfy: range `[0,1]`, symmetry, and monotonicity in
//! matching features. Instantiated for `FellegiSunterScorer` AND `FakeScorer`.

use domain::{IdentityFeatures, IdentityScorer};

fn feat(build: impl FnOnce(&mut IdentityFeatures)) -> IdentityFeatures {
    let mut f = IdentityFeatures::default();
    build(&mut f);
    f
}

/// Assert the invariants for `make()`'s scorer on canned inputs.
pub fn identity_scorer_contract<S: IdentityScorer>(make: impl Fn() -> S) {
    let scorer = make();

    // Range.
    let a = feat(|f| f.email = Some("ada@x.test".to_string()));
    let b = feat(|f| f.email = Some("ada@x.test".to_string()));
    let s = scorer.score(&a, &b).value();
    assert!((0.0..=1.0).contains(&s), "score {s} out of [0,1]");

    // Symmetry — use an OVERLAPPING pair (shared name, differing email) whose score is > 0, so an
    // order-sensitive (asymmetric) scorer would actually be caught. A disjoint pair scores 0 both
    // ways and would make this assertion vacuous.
    let sym_a = feat(|f| {
        f.name = Some("Ada".to_string());
        f.name_frequency = 0.1;
        f.email = Some("x@x.test".to_string());
    });
    let sym_b = feat(|f| {
        f.name = Some("Ada".to_string());
        f.name_frequency = 0.1;
        f.email = Some("y@y.test".to_string());
    });
    let forward = scorer.score(&sym_a, &sym_b).value();
    let backward = scorer.score(&sym_b, &sym_a).value();
    assert_eq!(forward, backward, "score must be symmetric");
    assert!(
        forward > 0.0,
        "symmetry probe must be non-vacuous (shared name scores > 0)"
    );

    // Monotonicity: adding a matching email never decreases the score.
    let base = feat(|f| {
        f.name = Some("Ada".to_string());
        f.name_frequency = 0.1;
    });
    let low = scorer.score(&base, &base).value();
    let more = feat(|f| {
        f.name = Some("Ada".to_string());
        f.name_frequency = 0.1;
        f.email = Some("z@z.test".to_string());
    });
    let high = scorer.score(&more, &more).value();
    assert!(high >= low, "monotonic: {high} >= {low}");
}
