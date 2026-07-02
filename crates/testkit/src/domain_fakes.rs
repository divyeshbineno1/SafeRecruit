//! Fakes for the pure DOMAIN ports (scorer + expansion policy). Run through the same contract
//! suites as the real impls so they cannot drift.

use domain::{
    Confidence, Depth, ExpansionDecision, ExpansionPolicy, IdentityFeatures, IdentityScore,
    IdentityScorer,
};

/// A trivial but contract-satisfying scorer: score scales with the number of matching signals, so
/// it is symmetric, in `[0,1]`, and monotonic.
#[derive(Clone, Copy, Debug, Default)]
pub struct FakeScorer;

impl IdentityScorer for FakeScorer {
    fn score(&self, a: &IdentityFeatures, b: &IdentityFeatures) -> IdentityScore {
        let mut n = 0usize;
        if a.shares_exact_key(b) {
            n += 2;
        }
        if a.name.is_some() && a.name == b.name {
            n += 1;
        }
        n += a.neighbors.intersection(&b.neighbors).count();
        IdentityScore::from_confidence(Confidence::clamp((n as f64) * 0.2))
    }
}

/// An expansion policy that always returns a fixed decision (depth-invariant).
#[derive(Clone, Copy, Debug)]
pub struct FakeExpansionPolicy(pub ExpansionDecision);

impl ExpansionPolicy for FakeExpansionPolicy {
    fn may_expand_associates(&self, _at_depth: Depth) -> ExpansionDecision {
        self.0
    }
}
