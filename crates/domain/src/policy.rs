//! The associate-expansion gate — the single P1 rail and the domain surface of the dev/compliant
//! kill-switch. `ExpansionPolicy` is a pure sync port; `application`'s `PolicyGate` implements the
//! same trait later without touching the frontier.
//!
//! The profile identifier is the DOMAIN-owned [`crate::PolicyProfileId`] (seeded in P0's
//! `policy_profile.rs`); P1 REUSES it rather than redefining a second profile enum (the domain
//! cannot depend on `application`, and there must be exactly one profile type in the domain).

use crate::frontier::Depth;
use crate::policy_profile::PolicyProfileId;

/// How associate expansion is configured for a scan.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum ExpansionMode {
    /// Associate expansion proceeds (dev).
    Allowed,
    /// Associate expansion is gated by a profile (compliant/prod).
    Gated {
        /// The profile that gated it (carried through to the wire `profile` field in P6).
        profile: PolicyProfileId,
    },
}

/// The decision returned when the frontier asks whether it may expand associates at a depth.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum ExpansionDecision {
    /// Expansion permitted.
    Allow,
    /// Expansion gated; the frontier stops with `AssociateExpansionGated { profile }`.
    Gate {
        /// The gating profile.
        profile: PolicyProfileId,
    },
}

/// The pure, sync associate-expansion port. Takes the depth being expanded INTO; a later impl may
/// also take a `SubjectRef` for per-subject jurisdiction gating without changing the frontier.
pub trait ExpansionPolicy {
    /// Whether the frontier may expand associates at `at_depth` (the child depth being enqueued).
    fn may_expand_associates(&self, at_depth: Depth) -> ExpansionDecision;
}

/// The default static policy: `Allowed` never gates; `Gated { profile }` always gates.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StaticExpansionPolicy(pub ExpansionMode);

impl ExpansionPolicy for StaticExpansionPolicy {
    fn may_expand_associates(&self, _at_depth: Depth) -> ExpansionDecision {
        match self.0 {
            ExpansionMode::Allowed => ExpansionDecision::Allow,
            ExpansionMode::Gated { profile } => ExpansionDecision::Gate { profile },
        }
    }
}
