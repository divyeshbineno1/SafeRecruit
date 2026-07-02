//! Determinism: same seed + inputs => byte-identical serialized result, and a frontier resumed
//! from a mid-run serialization equals an uninterrupted run.

use std::collections::{BTreeMap, BTreeSet};

use domain::{
    Confidence, Depth, ExpansionMode, FrontierStep, Neighbor, PersonId, PolicyProfile, ScanBudget,
    ScanConfig, ScanFrontier, ScanOutcome, StaticExpansionPolicy, TenantId,
};
use proptest::prelude::*;
use testkit::{AdaFixture, canonical_json};
use uuid::Uuid;

fn pid(n: u128) -> PersonId {
    PersonId(Uuid::from_u128(n + 1))
}
fn nb(node: PersonId, c: f64) -> Neighbor {
    Neighbor {
        node,
        via: None,
        edge_confidence: Confidence::clamp(c),
    }
}
fn cfg(depth: u16, budget: u32) -> ScanConfig {
    ScanConfig {
        max_depth: Depth(depth),
        budget: ScanBudget(budget),
        tenant: TenantId(Uuid::from_u128(9999)),
    }
}
fn policy(gated: bool) -> StaticExpansionPolicy {
    if gated {
        StaticExpansionPolicy(ExpansionMode::Gated {
            profile: PolicyProfile::Compliant,
        })
    } else {
        StaticExpansionPolicy(ExpansionMode::Allowed)
    }
}

fn build_neighbours(
    n_nodes: usize,
    edges: &[(usize, usize, f64)],
) -> (Vec<PersonId>, BTreeMap<PersonId, Vec<Neighbor>>) {
    let ids: Vec<PersonId> = (0..n_nodes).map(|i| pid(i as u128)).collect();
    let mut nbrs: BTreeMap<PersonId, Vec<Neighbor>> = BTreeMap::new();
    for &(a, b, c) in edges {
        if a < n_nodes && b < n_nodes {
            nbrs.entry(ids[a]).or_default().push(nb(ids[b], c));
        }
    }
    (ids, nbrs)
}

#[derive(PartialEq, Eq, Debug)]
struct FinalState {
    outcome: ScanOutcome,
    visited: Vec<PersonId>,
    boundary: Vec<PersonId>,
    expanded: u32,
}

fn final_state(frontier: &ScanFrontier, outcome: ScanOutcome) -> FinalState {
    let visited: BTreeSet<PersonId> = frontier.visited().copied().collect();
    let boundary: BTreeSet<PersonId> = frontier.boundary().copied().collect();
    FinalState {
        outcome,
        visited: visited.into_iter().collect(),
        boundary: boundary.into_iter().collect(),
        expanded: frontier.expanded_count(),
    }
}

fn run_plain(
    ids: &[PersonId],
    nbrs: &BTreeMap<PersonId, Vec<Neighbor>>,
    md: u16,
    budget: u32,
    gated: bool,
) -> FinalState {
    let pol = policy(gated);
    let mut f = ScanFrontier::new(cfg(md, budget), ids[0]);
    let outcome = drive(&mut f, nbrs, &pol);
    final_state(&f, outcome)
}

fn run_resume(
    ids: &[PersonId],
    nbrs: &BTreeMap<PersonId, Vec<Neighbor>>,
    md: u16,
    budget: u32,
    gated: bool,
    cut: usize,
) -> FinalState {
    let pol = policy(gated);
    let mut f = ScanFrontier::new(cfg(md, budget), ids[0]);
    // Run at most `cut` expand steps, then serialize/deserialize and continue.
    let mut steps = 0;
    loop {
        if steps >= cut {
            break;
        }
        match f.poll() {
            FrontierStep::Terminal(_) => break,
            FrontierStep::Expand(item) => {
                let neighbours = nbrs.get(&item.node).cloned().unwrap_or_default();
                f.record_expansion(item.node, neighbours, &pol).unwrap();
                steps += 1;
            }
        }
    }
    let bytes = serde_json::to_vec(&f).expect("serialize frontier");
    let mut resumed: ScanFrontier = serde_json::from_slice(&bytes).expect("deserialize frontier");
    let outcome = drive(&mut resumed, nbrs, &pol);
    final_state(&resumed, outcome)
}

fn drive(
    frontier: &mut ScanFrontier,
    nbrs: &BTreeMap<PersonId, Vec<Neighbor>>,
    pol: &StaticExpansionPolicy,
) -> ScanOutcome {
    let mut steps = 0;
    loop {
        steps += 1;
        assert!(steps < 100_000, "must terminate");
        match frontier.poll() {
            FrontierStep::Terminal(o) => return o,
            FrontierStep::Expand(item) => {
                let neighbours = nbrs.get(&item.node).cloned().unwrap_or_default();
                frontier
                    .record_expansion(item.node, neighbours, pol)
                    .unwrap();
            }
        }
    }
}

proptest! {
    /// Same config => two independent fixture builds + runs serialize byte-identically.
    #[test]
    fn prop_determinism_byte_identical(md in 0u16..3, budget in 0u32..20, gated in any::<bool>()) {
        let pol = policy(gated);
        let a = AdaFixture::build().run_scan(md, budget, &pol);
        let b = AdaFixture::build().run_scan(md, budget, &pol);
        prop_assert_eq!(canonical_json(&a), canonical_json(&b));
    }

    /// A frontier serialized mid-run, deserialized, and continued equals an uninterrupted run.
    #[test]
    fn prop_frontier_resume_equivalence(
        n in 1usize..7,
        edges in prop::collection::vec((0usize..7, 0usize..7, 0.0f64..1.0), 0..20),
        md in 0u16..4,
        budget in 0u32..20,
        gated in any::<bool>(),
        cut in 0usize..8,
    ) {
        let (ids, nbrs) = build_neighbours(n, &edges);
        prop_assert_eq!(
            run_plain(&ids, &nbrs, md, budget, gated),
            run_resume(&ids, &nbrs, md, budget, gated, cut)
        );
    }
}
