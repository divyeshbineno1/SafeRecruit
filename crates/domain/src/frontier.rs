//! The BFS scan frontier — a pure, serializable state machine. The application owns the (impure)
//! neighbour-fetch loop; the domain owns the invariants: no expansion past depth N, `|expanded| <=
//! budget`, canonical dedupe, and an EXPLICIT terminal on every path (never a silent stop).
//!
//! `StoppedReason`/`ScanOutcome` live here (relocated + fleshed out from the P0 `scan` seed) so
//! there is exactly ONE `StoppedReason` in the domain. P6's wire `ScanStopReason` (events.rs) is a
//! DISTINCT superset type; it maps `AssociateExpansionGated { profile }` ->
//! `PolicyGated { rail: "associate_expansion", .. }` exactly once in `ScanService::run`.

use std::collections::BTreeSet;

use crate::error::DomainError;
use crate::ids::{EdgeId, PersonId, TenantId};
use crate::policy::{ExpansionDecision, ExpansionPolicy};
use crate::policy_profile::PolicyProfileId;
use crate::value::confidence::Confidence;

/// Scan depth (0 = candidate only).
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct Depth(pub u16);

/// Scan budget (max nodes expanded).
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct ScanBudget(pub u32);

/// BFS ordering priority. Shallower depth first; within a depth, higher confidence first (encoded
/// as `rank = round((1 - confidence) * 1e6)`, so a lower rank sorts first).
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct Priority {
    depth: Depth,
    rank: u32,
}

/// A strict-total-order key over the ready set: `(priority, node)`. The `node` tiebreak guarantees
/// two distinct nodes with identical priority get distinct keys, so the set can never collapse them.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct FrontierKey {
    priority: Priority,
    node: PersonId,
}

/// A node waiting to be (or being) expanded.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct FrontierItem {
    /// The node.
    pub node: PersonId,
    /// Its depth from the seed.
    pub depth: Depth,
    /// The edge it was reached through (if any).
    pub via: Option<EdgeId>,
}

/// An entry in the ready set (`BTreeSet` — serializes as an array, so the frontier round-trips).
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize,
)]
struct FrontierEntry {
    key: FrontierKey,
    item: FrontierItem,
}

/// A neighbour discovered by the (external) fetch of a node.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct Neighbor {
    /// The neighbour node.
    pub node: PersonId,
    /// The edge it was reached through.
    pub via: Option<EdgeId>,
    /// The confidence of that edge (drives ordering, never re-mints ids).
    pub edge_confidence: Confidence,
}

/// The scan configuration.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct ScanConfig {
    /// Maximum depth (nodes deeper than this are drawn as boundary, not expanded).
    pub max_depth: Depth,
    /// Maximum nodes to expand.
    pub budget: ScanBudget,
    /// Owning tenant.
    pub tenant: TenantId,
}

/// Why a scan stopped short of a natural drain. The three non-silent early stops the product must
/// surface to the recruiter.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum StoppedReason {
    /// The budget was exhausted; `expanded` is the exact count reached.
    BudgetExhausted {
        /// The configured budget.
        budget: ScanBudget,
        /// The exact number expanded.
        expanded: u32,
    },
    /// The depth cap held boundary nodes back.
    DepthReached {
        /// The configured max depth.
        max_depth: Depth,
    },
    /// The associate-expansion rail gated further recursion.
    AssociateExpansionGated {
        /// The gating profile (rendered as the wire `profile` in P6).
        profile: PolicyProfileId,
    },
}

/// The terminal outcome. `Completed` = natural drain with an EMPTY boundary ONLY.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum ScanOutcome {
    /// The frontier drained naturally (boundary empty).
    Completed,
    /// The scan stopped early for the given reason.
    Stopped(StoppedReason),
}

/// What `poll()` hands back: the next node to expand, or a terminal outcome.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum FrontierStep {
    /// Fetch this node's neighbours (externally), then call `record_expansion`.
    Expand(FrontierItem),
    /// The scan is over.
    Terminal(ScanOutcome),
}

/// The pure scan-frontier state machine. Fully serializable so a run can be paused/resumed.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct ScanFrontier {
    config: ScanConfig,
    ready: BTreeSet<FrontierEntry>,
    visited: BTreeSet<PersonId>,
    boundary: BTreeSet<PersonId>,
    seen: BTreeSet<PersonId>,
    expanded: u32,
    terminal: Option<ScanOutcome>,
}

/// `rank = round((1 - confidence) * 1e6)` — higher confidence sorts first. Deterministic.
fn rank_of(confidence: Confidence) -> u32 {
    let r = ((1.0 - confidence.value()) * 1_000_000.0).round();
    // r is in [0, 1e6]; clamp defensively into u32.
    r.clamp(0.0, f64::from(u32::MAX)) as u32
}

impl ScanFrontier {
    /// Start a scan from `seed` (the candidate at depth 0, confidence 1.0).
    #[must_use]
    pub fn new(config: ScanConfig, seed: PersonId) -> Self {
        let mut ready = BTreeSet::new();
        ready.insert(FrontierEntry {
            key: FrontierKey {
                priority: Priority {
                    depth: Depth(0),
                    rank: 0,
                },
                node: seed,
            },
            item: FrontierItem {
                node: seed,
                depth: Depth(0),
                via: None,
            },
        });
        let mut seen = BTreeSet::new();
        seen.insert(seed);
        Self {
            config,
            ready,
            visited: BTreeSet::new(),
            boundary: BTreeSet::new(),
            seen,
            expanded: 0,
            terminal: None,
        }
    }

    /// Peek the next step. Pure: the budget is checked BEFORE handing out a node, so `expanded`
    /// never exceeds `budget`. A terminal is always an explicit `ScanOutcome`.
    pub fn poll(&mut self) -> FrontierStep {
        if let Some(outcome) = &self.terminal {
            return FrontierStep::Terminal(outcome.clone());
        }
        if self.expanded >= self.config.budget.0 {
            self.drain_ready_to_boundary();
            let outcome = ScanOutcome::Stopped(StoppedReason::BudgetExhausted {
                budget: self.config.budget,
                expanded: self.expanded,
            });
            self.terminal = Some(outcome.clone());
            return FrontierStep::Terminal(outcome);
        }
        match self.ready.iter().next() {
            Some(entry) => FrontierStep::Expand(entry.item),
            None => {
                let outcome = if self.boundary.is_empty() {
                    ScanOutcome::Completed
                } else {
                    ScanOutcome::Stopped(StoppedReason::DepthReached {
                        max_depth: self.config.max_depth,
                    })
                };
                self.terminal = Some(outcome.clone());
                FrontierStep::Terminal(outcome)
            }
        }
    }

    /// Record the neighbours of `node` (the current head returned by `poll`). Increments the
    /// expanded meter, dedupes by canonical id, enqueues in-depth neighbours, draws
    /// beyond-depth/gated neighbours as boundary, and may transition to a terminal state.
    pub fn record_expansion(
        &mut self,
        node: PersonId,
        neighbors: Vec<Neighbor>,
        policy: &dyn ExpansionPolicy,
    ) -> Result<(), DomainError> {
        if self.terminal.is_some() {
            return Err(DomainError::FrontierAlreadyTerminal);
        }
        let entry = self.ready.pop_first().ok_or(DomainError::UnknownNode)?;
        if entry.item.node != node {
            // Not the frontier head — restore and reject.
            self.ready.insert(entry);
            return Err(DomainError::UnknownNode);
        }

        let depth = entry.item.depth;
        self.visited.insert(node);
        self.expanded = self.expanded.saturating_add(1);

        let child = Depth(depth.0.saturating_add(1));
        let within_depth = child.0 <= self.config.max_depth.0;
        // Consult the associate gate at most once per expansion (only when children are in-depth).
        let decision = if within_depth {
            Some(policy.may_expand_associates(child))
        } else {
            None
        };

        let mut batch_seen: BTreeSet<PersonId> = BTreeSet::new();
        let mut gated: Option<PolicyProfileId> = None;

        for nb in &neighbors {
            if nb.node == node {
                continue; // self-loop
            }
            if !batch_seen.insert(nb.node) {
                continue; // duplicate within this batch
            }
            if self.seen.contains(&nb.node) {
                continue; // already visited / ready / boundary (canonical dedupe)
            }
            match decision {
                Some(ExpansionDecision::Allow) => {
                    let key = FrontierKey {
                        priority: Priority {
                            depth: child,
                            rank: rank_of(nb.edge_confidence),
                        },
                        node: nb.node,
                    };
                    self.ready.insert(FrontierEntry {
                        key,
                        item: FrontierItem {
                            node: nb.node,
                            depth: child,
                            via: nb.via,
                        },
                    });
                    self.seen.insert(nb.node);
                }
                Some(ExpansionDecision::Gate { profile }) => {
                    self.boundary.insert(nb.node);
                    self.seen.insert(nb.node);
                    gated = Some(profile);
                }
                None => {
                    // Depth-capped: drawn but not expanded.
                    self.boundary.insert(nb.node);
                    self.seen.insert(nb.node);
                }
            }
        }

        if let Some(profile) = gated {
            self.terminal = Some(ScanOutcome::Stopped(
                StoppedReason::AssociateExpansionGated { profile },
            ));
        }
        Ok(())
    }

    fn drain_ready_to_boundary(&mut self) {
        for entry in std::mem::take(&mut self.ready) {
            self.boundary.insert(entry.item.node);
        }
    }

    /// The terminal outcome, if the frontier has terminated.
    #[must_use]
    pub fn outcome(&self) -> Option<&ScanOutcome> {
        self.terminal.as_ref()
    }

    /// The exact number of nodes expanded.
    #[must_use]
    pub fn expanded_count(&self) -> u32 {
        self.expanded
    }

    /// The expanded (visited) nodes.
    pub fn visited(&self) -> impl Iterator<Item = &PersonId> {
        self.visited.iter()
    }

    /// The drawn-but-not-expanded (boundary) nodes.
    pub fn boundary(&self) -> impl Iterator<Item = &PersonId> {
        self.boundary.iter()
    }

    /// The nodes currently enqueued to expand (ready set), by id. Additive read accessor for the
    /// application (the P6 `ScanService` diffs `ready`/`boundary` across a `record_expansion` to
    /// label each discovered neighbour ready-vs-boundary in a `NodeExpanded` event). Read-only: no
    /// field/serialization change, so P1 goldens are unaffected.
    pub fn ready_nodes(&self) -> impl Iterator<Item = &PersonId> {
        self.ready.iter().map(|e| &e.item.node)
    }
}

#[cfg(test)]
mod tests {
    //! In-crate tests that need the private `FrontierKey`/`Priority` internals — notably the
    //! strict-total-order property that guarantees the `BTreeSet` ready set can never collapse two
    //! distinct nodes into one key.
    use super::*;
    use proptest::prelude::*;

    fn fkey(depth: u16, rank: u32, node: u128) -> FrontierKey {
        FrontierKey {
            priority: Priority {
                depth: Depth(depth),
                rank,
            },
            node: PersonId(uuid::Uuid::from_u128(node)),
        }
    }

    proptest! {
        /// `FrontierKey` ordering (priority then node tiebreak) is a STRICT TOTAL ORDER:
        /// reflexive-equal, antisymmetric, transitive, and total (any two compare).
        #[test]
        fn prop_priority_frontierkey_is_strict_total_order(
            a in (0u16..4, 0u32..1000, 1u128..8),
            b in (0u16..4, 0u32..1000, 1u128..8),
            c in (0u16..4, 0u32..1000, 1u128..8),
        ) {
            let (ka, kb, kc) = (fkey(a.0, a.1, a.2), fkey(b.0, b.1, b.2), fkey(c.0, c.1, c.2));

            // Reflexive equality.
            prop_assert_eq!(ka.cmp(&ka), core::cmp::Ordering::Equal);
            // Totality: any two keys are comparable, and comparison is antisymmetric.
            prop_assert_eq!(ka.cmp(&kb), kb.cmp(&ka).reverse());
            // Equal keys imply equal components (distinct nodes => distinct keys).
            if ka == kb {
                prop_assert_eq!(a.2, b.2);
            }
            // Transitivity.
            if ka <= kb && kb <= kc {
                prop_assert!(ka <= kc);
            }
        }
    }
}
