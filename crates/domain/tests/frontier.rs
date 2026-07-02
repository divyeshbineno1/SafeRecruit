//! Scan-frontier state machine: unit behaviour, the expansion-policy contract, and the invariant
//! properties (depth bound, budget bound, canonical dedupe, explicit termination, disjointness).

use std::collections::{BTreeMap, BTreeSet};

use domain::{
    Confidence, Depth, DomainError, ExpansionDecision, ExpansionMode, FrontierStep, Neighbor,
    PolicyProfile, ScanBudget, ScanConfig, ScanFrontier, ScanOutcome, StaticExpansionPolicy,
    StoppedReason, TenantId,
};
use proptest::prelude::*;
use testkit::FakeExpansionPolicy;
use testkit::contracts::expansion_policy::expansion_policy_contract;
use uuid::Uuid;

fn pid(n: u128) -> domain::PersonId {
    domain::PersonId(Uuid::from_u128(n))
}
fn tid() -> TenantId {
    TenantId(Uuid::from_u128(9999))
}
fn conf(v: f64) -> Confidence {
    Confidence::clamp(v)
}
fn nb(node: domain::PersonId, c: f64) -> Neighbor {
    Neighbor {
        node,
        via: None,
        edge_confidence: conf(c),
    }
}
fn cfg(depth: u16, budget: u32) -> ScanConfig {
    ScanConfig {
        max_depth: Depth(depth),
        budget: ScanBudget(budget),
        tenant: tid(),
    }
}
fn allow() -> StaticExpansionPolicy {
    StaticExpansionPolicy(ExpansionMode::Allowed)
}
fn gate() -> StaticExpansionPolicy {
    StaticExpansionPolicy(ExpansionMode::Gated {
        profile: PolicyProfile::Compliant,
    })
}

/// Drive a frontier to a terminal outcome using a canned neighbour map.
fn pump(
    frontier: &mut ScanFrontier,
    neighbours: &BTreeMap<domain::PersonId, Vec<Neighbor>>,
    policy: &StaticExpansionPolicy,
) -> ScanOutcome {
    loop {
        match frontier.poll() {
            FrontierStep::Terminal(outcome) => return outcome,
            FrontierStep::Expand(item) => {
                let nbrs = neighbours.get(&item.node).cloned().unwrap_or_default();
                frontier
                    .record_expansion(item.node, nbrs, policy)
                    .expect("expansion before terminal");
            }
        }
    }
}

// ---- unit ----

#[test]
fn seed_only_depth0_budget_high_completes() {
    let seed = pid(1);
    let mut f = ScanFrontier::new(cfg(0, 500), seed);
    let outcome = pump(&mut f, &BTreeMap::new(), &allow());
    assert_eq!(outcome, ScanOutcome::Completed);
    assert_eq!(f.expanded_count(), 1);
    assert_eq!(f.boundary().count(), 0);
}

#[test]
fn depth1_expands_neighbours_and_draws_depth2_as_boundary() {
    let (s, a, b, c) = (pid(1), pid(2), pid(3), pid(4));
    let mut nbrs = BTreeMap::new();
    nbrs.insert(s, vec![nb(a, 0.9), nb(b, 0.8)]);
    nbrs.insert(a, vec![nb(c, 0.7)]); // c is depth 2
    let mut f = ScanFrontier::new(cfg(1, 500), s);
    let outcome = pump(&mut f, &nbrs, &allow());
    assert_eq!(
        outcome,
        ScanOutcome::Stopped(StoppedReason::DepthReached {
            max_depth: Depth(1)
        })
    );
    assert_eq!(f.expanded_count(), 3); // s, a, b
    let boundary: BTreeSet<_> = f.boundary().copied().collect();
    assert!(boundary.contains(&c), "depth-2 node drawn as boundary");
    assert!(!f.visited().any(|v| *v == c), "depth-2 node never expanded");
}

#[test]
fn stops_at_budget_with_exact_count() {
    let (s, a, b, c) = (pid(1), pid(2), pid(3), pid(4));
    let mut nbrs = BTreeMap::new();
    nbrs.insert(s, vec![nb(a, 0.9), nb(b, 0.8)]);
    nbrs.insert(a, vec![nb(c, 0.7)]);
    let mut f = ScanFrontier::new(cfg(5, 2), s); // budget 2
    let outcome = pump(&mut f, &nbrs, &allow());
    match outcome {
        ScanOutcome::Stopped(StoppedReason::BudgetExhausted { budget, expanded }) => {
            assert_eq!(budget, ScanBudget(2));
            assert_eq!(expanded, 2);
        }
        other => panic!("expected BudgetExhausted, got {other:?}"),
    }
    assert_eq!(f.expanded_count(), 2);
}

#[test]
fn budget_zero_stops_immediately_seed_in_boundary() {
    let seed = pid(1);
    let mut f = ScanFrontier::new(cfg(3, 0), seed);
    let outcome = pump(&mut f, &BTreeMap::new(), &allow());
    assert_eq!(
        outcome,
        ScanOutcome::Stopped(StoppedReason::BudgetExhausted {
            budget: ScanBudget(0),
            expanded: 0
        })
    );
    assert_eq!(f.expanded_count(), 0);
    assert!(f.boundary().any(|b| *b == seed), "seed drawn as boundary");
}

#[test]
fn depth_zero_never_expands_neighbours() {
    let (s, a, b) = (pid(1), pid(2), pid(3));
    let mut nbrs = BTreeMap::new();
    nbrs.insert(s, vec![nb(a, 0.9), nb(b, 0.8)]);
    let mut f = ScanFrontier::new(cfg(0, 500), s);
    let outcome = pump(&mut f, &nbrs, &allow());
    assert_eq!(
        outcome,
        ScanOutcome::Stopped(StoppedReason::DepthReached {
            max_depth: Depth(0)
        })
    );
    assert_eq!(f.expanded_count(), 1); // only the seed
    let boundary: BTreeSet<_> = f.boundary().copied().collect();
    assert!(boundary.contains(&a) && boundary.contains(&b));
}

#[test]
fn gated_policy_stops_with_associate_expansion_gated() {
    let (s, a, b) = (pid(1), pid(2), pid(3));
    let mut nbrs = BTreeMap::new();
    nbrs.insert(s, vec![nb(a, 0.9), nb(b, 0.8)]);
    let mut f = ScanFrontier::new(cfg(1, 500), s);
    let outcome = pump(&mut f, &nbrs, &gate());
    assert_eq!(
        outcome,
        ScanOutcome::Stopped(StoppedReason::AssociateExpansionGated {
            profile: PolicyProfile::Compliant
        })
    );
    assert_eq!(f.expanded_count(), 1); // candidate only
    let boundary: BTreeSet<_> = f.boundary().copied().collect();
    assert!(
        boundary.contains(&a) && boundary.contains(&b),
        "associates drawn as boundary"
    );
}

#[test]
fn record_expansion_wrong_node_errors() {
    let seed = pid(1);
    let mut f = ScanFrontier::new(cfg(2, 500), seed);
    // poll hands out `seed`; recording a DIFFERENT node is a misuse -> UnknownNode.
    assert!(matches!(f.poll(), FrontierStep::Expand(_)));
    let err = f
        .record_expansion(pid(999), vec![], &allow())
        .expect_err("wrong-node record must error");
    assert_eq!(err, DomainError::UnknownNode);
    // The frontier is unchanged (seed still expandable).
    assert!(matches!(f.poll(), FrontierStep::Expand(item) if item.node == seed));
}

#[test]
fn record_expansion_after_terminal_errors() {
    let seed = pid(1);
    let mut f = ScanFrontier::new(cfg(0, 500), seed);
    let _ = pump(&mut f, &BTreeMap::new(), &allow());
    // Now terminal; a further record must error.
    let err = f
        .record_expansion(seed, vec![], &allow())
        .expect_err("must reject after terminal");
    assert_eq!(err, DomainError::FrontierAlreadyTerminal);
}

#[test]
fn duplicate_neighbour_within_batch_and_revisit_deduped() {
    let (s, a) = (pid(1), pid(2));
    let mut nbrs = BTreeMap::new();
    // 'a' appears twice in the batch AND is a self-referential revisit target.
    nbrs.insert(s, vec![nb(a, 0.9), nb(a, 0.9)]);
    nbrs.insert(a, vec![nb(s, 0.9), nb(a, 0.9)]); // revisit s + self-loop
    let mut f = ScanFrontier::new(cfg(3, 500), s);
    let outcome = pump(&mut f, &nbrs, &allow());
    assert_eq!(outcome, ScanOutcome::Completed);
    assert_eq!(f.expanded_count(), 2, "s and a each expanded exactly once");
}

#[test]
fn priority_collision_loses_no_node() {
    // Many neighbours with IDENTICAL depth+confidence must all still be expanded (distinct
    // FrontierKeys via the id tiebreak) — none collapsed/lost.
    let s = pid(1);
    let others: Vec<_> = (2..=9).map(pid).collect();
    let mut nbrs = BTreeMap::new();
    nbrs.insert(s, others.iter().map(|o| nb(*o, 0.5)).collect());
    for o in &others {
        nbrs.insert(*o, vec![]);
    }
    let mut f = ScanFrontier::new(cfg(1, 500), s);
    let outcome = pump(&mut f, &nbrs, &allow());
    assert_eq!(outcome, ScanOutcome::Completed);
    assert_eq!(f.expanded_count(), 1 + others.len() as u32);
}

// ---- expansion-policy contract (real StaticExpansionPolicy AND FakeExpansionPolicy) ----

#[test]
fn expansion_policy_contract_real_and_fake() {
    expansion_policy_contract(&allow(), ExpansionDecision::Allow);
    let profile = PolicyProfile::Compliant;
    expansion_policy_contract(&gate(), ExpansionDecision::Gate { profile });
    expansion_policy_contract(
        &FakeExpansionPolicy(ExpansionDecision::Allow),
        ExpansionDecision::Allow,
    );
    expansion_policy_contract(
        &FakeExpansionPolicy(ExpansionDecision::Gate { profile }),
        ExpansionDecision::Gate { profile },
    );
}

// ---- property invariants ----

struct RunResult {
    expanded: Vec<(domain::PersonId, u16)>,
    outcome: ScanOutcome,
    visited: BTreeSet<domain::PersonId>,
    boundary: BTreeSet<domain::PersonId>,
    expanded_count: u32,
    terminated: bool,
}

fn build_neighbours(
    n_nodes: usize,
    edges: &[(usize, usize, f64)],
) -> (
    Vec<domain::PersonId>,
    BTreeMap<domain::PersonId, Vec<Neighbor>>,
) {
    let ids: Vec<domain::PersonId> = (0..n_nodes).map(|i| pid(i as u128 + 1)).collect();
    let mut nbrs: BTreeMap<domain::PersonId, Vec<Neighbor>> = BTreeMap::new();
    for &(a, b, c) in edges {
        if a < n_nodes && b < n_nodes {
            nbrs.entry(ids[a]).or_default().push(nb(ids[b], c));
        }
    }
    (ids, nbrs)
}

fn run(
    ids: &[domain::PersonId],
    nbrs: &BTreeMap<domain::PersonId, Vec<Neighbor>>,
    max_depth: u16,
    budget: u32,
    gated: bool,
) -> RunResult {
    let policy = if gated { gate() } else { allow() };
    let mut f = ScanFrontier::new(cfg(max_depth, budget), ids[0]);
    let mut expanded = Vec::new();
    let mut terminated = false;
    let mut steps = 0u32;
    let outcome = loop {
        steps += 1;
        if steps > 50_000 {
            break f.outcome().cloned().unwrap_or(ScanOutcome::Completed);
        }
        match f.poll() {
            FrontierStep::Terminal(o) => {
                terminated = true;
                break o;
            }
            FrontierStep::Expand(item) => {
                expanded.push((item.node, item.depth.0));
                let neighbours = nbrs.get(&item.node).cloned().unwrap_or_default();
                f.record_expansion(item.node, neighbours, &policy).unwrap();
            }
        }
    };
    RunResult {
        expanded,
        outcome,
        visited: f.visited().copied().collect(),
        boundary: f.boundary().copied().collect(),
        expanded_count: f.expanded_count(),
        terminated,
    }
}

/// Generated params: (n_nodes, edges as (from, to, confidence), max_depth, budget, gated).
type GraphParams = (usize, Vec<(usize, usize, f64)>, u16, u32, bool);

fn strategy() -> impl Strategy<Value = GraphParams> {
    (
        1usize..8,
        prop::collection::vec((0usize..8, 0usize..8, 0.0f64..1.0), 0..24),
        0u16..4,
        0u32..24,
        any::<bool>(),
    )
}

proptest! {
    #[test]
    fn prop_no_node_expanded_beyond_max_depth((n, edges, md, b, g) in strategy()) {
        let (ids, nbrs) = build_neighbours(n, &edges);
        let r = run(&ids, &nbrs, md, b, g);
        prop_assert!(r.expanded.iter().all(|(_, d)| *d <= md));
    }

    #[test]
    fn prop_expanded_count_never_exceeds_budget((n, edges, md, b, g) in strategy()) {
        let (ids, nbrs) = build_neighbours(n, &edges);
        let r = run(&ids, &nbrs, md, b, g);
        prop_assert!(r.expanded_count <= b);
    }

    #[test]
    fn prop_canonical_dedupe_no_node_expanded_twice((n, edges, md, b, g) in strategy()) {
        let (ids, nbrs) = build_neighbours(n, &edges);
        let r = run(&ids, &nbrs, md, b, g);
        let unique: BTreeSet<_> = r.expanded.iter().map(|(node, _)| *node).collect();
        prop_assert_eq!(unique.len(), r.expanded.len());
    }

    #[test]
    fn prop_frontier_always_terminates((n, edges, md, b, g) in strategy()) {
        let (ids, nbrs) = build_neighbours(n, &edges);
        let r = run(&ids, &nbrs, md, b, g);
        prop_assert!(r.terminated);
    }

    #[test]
    fn prop_terminal_is_explicit((n, edges, md, b, g) in strategy()) {
        let (ids, nbrs) = build_neighbours(n, &edges);
        let r = run(&ids, &nbrs, md, b, g);
        // Completed only with an EMPTY boundary; otherwise an explicit Stopped reason.
        match r.outcome {
            ScanOutcome::Completed => prop_assert!(r.boundary.is_empty()),
            ScanOutcome::Stopped(_) => {}
        }
    }

    #[test]
    fn prop_boundary_disjoint_from_visited((n, edges, md, b, g) in strategy()) {
        let (ids, nbrs) = build_neighbours(n, &edges);
        let r = run(&ids, &nbrs, md, b, g);
        prop_assert!(r.visited.is_disjoint(&r.boundary));
    }
}
