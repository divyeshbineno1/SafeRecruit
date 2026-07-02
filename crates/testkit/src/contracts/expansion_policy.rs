//! Contract every `ExpansionPolicy` must satisfy in P1: a static policy returns the same decision
//! at every depth. Instantiated for `StaticExpansionPolicy(Allowed/Gated)` AND `FakeExpansionPolicy`.

use domain::{Depth, ExpansionDecision, ExpansionPolicy};

/// Assert `policy` returns `expected` at every depth (static policies are depth-invariant).
pub fn expansion_policy_contract(policy: &dyn ExpansionPolicy, expected: ExpansionDecision) {
    for d in [0u16, 1, 3, 7, 100] {
        assert_eq!(
            policy.may_expand_associates(Depth(d)),
            expected,
            "a static expansion policy must be depth-invariant (depth {d})"
        );
    }
}
