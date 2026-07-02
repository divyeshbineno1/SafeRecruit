//! Reversible merge. A `same_as` assertion links two persons with the deciding features that drove
//! it; `canonicalize` resolves the transitive closure to a deterministic representative (the lowest
//! UUIDv7), cycle-safe by construction; `unmerge` drops one assertion so the canonical map can be
//! recomputed losslessly.

use std::collections::BTreeMap;

use crate::ids::{AssertionId, PersonId, TenantId};
use crate::value::confidence::Confidence;
use crate::value::provenance::Provenance;

use super::routing::MergeRouting;

/// Which features drove a merge — persisted so a merge is auditable and reversible.
#[derive(Clone, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct DecidingFeatures {
    /// The exact keys that matched (e.g. `["email"]`), or the corroborating features for a review.
    pub matched: Vec<String>,
    /// The score at decision time.
    pub score: Option<Confidence>,
    /// The routing decision.
    pub routing: Option<MergeRouting>,
}

/// A `same_as` merge assertion between two persons.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct SameAs {
    /// Assertion id (drop this to unmerge).
    pub id: AssertionId,
    /// Owning tenant.
    pub tenant: TenantId,
    /// One endpoint.
    pub left: PersonId,
    /// The other endpoint.
    pub right: PersonId,
    /// Why the merge was made.
    pub deciding_features: DecidingFeatures,
    /// Merge confidence.
    pub confidence: Confidence,
    /// Provenance (recording seam).
    pub provenance: Provenance,
    /// How it was routed (auto / review).
    pub routing: MergeRouting,
}

/// Resolve every person touched by the assertions to its canonical representative (the lowest
/// UUIDv7 in its connected component). Iterative union-find whose parent pointers only ever point
/// toward a SMALLER id, so the parent chain strictly decreases and can never cycle — even for a
/// `a=b, b=c, c=a` input.
#[must_use]
pub fn canonicalize(assertions: &[SameAs]) -> BTreeMap<PersonId, PersonId> {
    let mut parent: BTreeMap<PersonId, PersonId> = BTreeMap::new();
    for a in assertions {
        parent.entry(a.left).or_insert(a.left);
        parent.entry(a.right).or_insert(a.right);
    }
    for a in assertions {
        union(&mut parent, a.left, a.right);
    }
    // Final: map each node to its (min) root.
    let nodes: Vec<PersonId> = parent.keys().copied().collect();
    let mut out = BTreeMap::new();
    for n in nodes {
        let root = find(&parent, n);
        out.insert(n, root);
    }
    out
}

/// Reverse a merge: return the assertion set with `drop` removed. The caller recomputes the
/// canonical map from the result (losslessly — nothing else changes).
#[must_use]
pub fn unmerge(assertions: &[SameAs], drop: AssertionId) -> Vec<SameAs> {
    assertions
        .iter()
        .filter(|a| a.id != drop)
        .cloned()
        .collect()
}

/// Find the root of `x` by following parent pointers to the fixed point. Terminates because
/// pointers strictly decrease toward the component minimum.
fn find(parent: &BTreeMap<PersonId, PersonId>, mut x: PersonId) -> PersonId {
    loop {
        let p = parent[&x];
        if p == x {
            return x;
        }
        x = p;
    }
}

fn union(parent: &mut BTreeMap<PersonId, PersonId>, x: PersonId, y: PersonId) {
    let rx = find(parent, x);
    let ry = find(parent, y);
    if rx == ry {
        return;
    }
    // Point the larger root at the smaller so roots are always component minima.
    let (hi, lo) = if rx > ry { (rx, ry) } else { (ry, rx) };
    parent.insert(hi, lo);
}
