//! `PolitenessDecision` — the resolved robots/rate posture for a host. A pure VALUE; the
//! *resolution* (from the active `PolicyProfile`) is the single choke point on `PolicyGate`
//! (`resolve_politeness`), never a scattered `if`. Relaxation is representable ONLY as the explicit
//! `RelaxedAgainstFixtures`/`Relaxed` variants a dev profile may return; `compliant` returns Strict.

/// How robots.txt is honored.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RobotsMode {
    /// Always obey robots.txt (compliant/prod).
    Strict,
    /// Dev-only: robots may be relaxed, but ONLY against fixtures/synthetic data.
    RelaxedAgainstFixtures,
}

/// How per-host rate limiting is applied.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RateMode {
    /// Enforce the per-host GCRA quota.
    Strict,
    /// Dev-only: no throttle (against fixtures).
    Relaxed,
}

/// The resolved politeness posture handed to the fetch adapter.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct PolitenessDecision {
    /// Robots posture.
    pub robots: RobotsMode,
    /// Rate posture.
    pub rate: RateMode,
}

impl PolitenessDecision {
    /// The strict posture (compliant/prod, and the safe default).
    #[must_use]
    pub const fn strict() -> Self {
        Self {
            robots: RobotsMode::Strict,
            rate: RateMode::Strict,
        }
    }

    /// The dev-relaxed posture (fixtures only).
    #[must_use]
    pub const fn relaxed() -> Self {
        Self {
            robots: RobotsMode::RelaxedAgainstFixtures,
            rate: RateMode::Relaxed,
        }
    }
}
