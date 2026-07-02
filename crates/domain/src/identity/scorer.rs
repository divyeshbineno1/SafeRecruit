//! The identity scorer — a Fellegi-Sunter-style additive-evidence model with non-negative match
//! weights and a bounded term-frequency down-weight for common names. The score is squashed into
//! `[0,1]` via `1 - e^{-w}`, which is (a) always in the unit interval and (b) monotonic in matching
//! features (adding a match only raises `w`, hence the score) — both are structural, proven by
//! proptest, not hoped for.

use std::collections::BTreeSet;

use crate::ids::PersonId;
use crate::value::confidence::Confidence;
use crate::value::identity::Platform;

/// Per-identity features fed to the scorer. `name_frequency` in `[0,1]` (higher = commoner name)
/// down-weights a name match. Pairwise corroboration is the intersection of `neighbors`.
#[derive(Clone, PartialEq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct IdentityFeatures {
    /// Exact key: email.
    pub email: Option<String>,
    /// Exact key: phone.
    pub phone: Option<String>,
    /// Exact key: a platform-verified handle.
    pub verified_handle: Option<String>,
    /// Display/legal name (weak; down-weighted by frequency).
    pub name: Option<String>,
    /// How common the name is, in `[0,1]` (higher = commoner => less evidence).
    pub name_frequency: f64,
    /// Neighbour set (shared-neighbour corroboration).
    pub neighbors: BTreeSet<PersonId>,
    /// The platform.
    pub platform: Option<Platform>,
    /// Coarse geo bucket.
    pub geo: Option<String>,
}

impl IdentityFeatures {
    /// Whether any exact key (email/phone/verified handle) is present-and-equal between the pair.
    #[must_use]
    pub fn shares_exact_key(&self, other: &IdentityFeatures) -> bool {
        opt_eq_ci(&self.email, &other.email)
            || opt_eq_ci(&self.phone, &other.phone)
            || opt_eq_ci(&self.verified_handle, &other.verified_handle)
    }
}

/// A match score in `[0,1]`.
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub struct IdentityScore(Confidence);

impl IdentityScore {
    /// Wrap a `Confidence` as a score (for alternative scorer implementations/fakes).
    #[must_use]
    pub fn from_confidence(c: Confidence) -> Self {
        Self(c)
    }

    /// The score as a `Confidence`.
    #[must_use]
    pub fn confidence(self) -> Confidence {
        self.0
    }

    /// The raw value.
    #[must_use]
    pub fn value(self) -> f64 {
        self.0.value()
    }
}

/// Non-negative match weights (non-negativity is what preserves monotonicity).
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct MatchWeights {
    /// Weight for an email match.
    pub email: f64,
    /// Weight for a phone match.
    pub phone: f64,
    /// Weight for a verified-handle match.
    pub verified_handle: f64,
    /// Base weight for a name match (scaled by `1 - name_frequency`).
    pub name_base: f64,
    /// Weight per shared neighbour.
    pub shared_neighbor: f64,
    /// Weight for a same-platform match.
    pub same_platform: f64,
    /// Weight for a same-geo match.
    pub same_geo: f64,
}

impl Default for MatchWeights {
    fn default() -> Self {
        Self {
            email: 6.0,
            phone: 5.0,
            verified_handle: 5.0,
            name_base: 1.0,
            shared_neighbor: 0.5,
            same_platform: 0.3,
            same_geo: 0.4,
        }
    }
}

/// The pure identity-scoring Strategy port.
pub trait IdentityScorer {
    /// Score two feature sets; result is in `[0,1]` and symmetric.
    fn score(&self, a: &IdentityFeatures, b: &IdentityFeatures) -> IdentityScore;
}

/// The Fellegi-Sunter additive-evidence scorer.
#[derive(Clone, Copy, Debug, Default)]
pub struct FellegiSunterScorer {
    /// Match weights.
    pub weights: MatchWeights,
}

impl FellegiSunterScorer {
    /// Construct with explicit weights.
    #[must_use]
    pub fn new(weights: MatchWeights) -> Self {
        Self { weights }
    }
}

impl IdentityScorer for FellegiSunterScorer {
    fn score(&self, a: &IdentityFeatures, b: &IdentityFeatures) -> IdentityScore {
        let w = &self.weights;
        let mut total = 0.0_f64;

        if opt_eq_ci(&a.email, &b.email) {
            total += w.email;
        }
        if opt_eq_ci(&a.phone, &b.phone) {
            total += w.phone;
        }
        if opt_eq_ci(&a.verified_handle, &b.verified_handle) {
            total += w.verified_handle;
        }
        if name_match(&a.name, &b.name) {
            // Sanitize a non-finite frequency to 0.0 so a matching name can never LOWER the score
            // (monotonicity); an out-of-range finite value is clamped into [0,1].
            let raw = a.name_frequency.max(b.name_frequency);
            let freq = if raw.is_finite() {
                raw.clamp(0.0, 1.0)
            } else {
                0.0
            };
            total += w.name_base * (1.0 - freq);
        }
        let shared = a.neighbors.intersection(&b.neighbors).count();
        total += w.shared_neighbor * (shared as f64);
        if a.platform.is_some() && a.platform == b.platform {
            total += w.same_platform;
        }
        if opt_eq_ci(&a.geo, &b.geo) {
            total += w.same_geo;
        }

        // 1 - e^{-w} in [0,1); monotonic increasing in the non-negative total.
        let score = 1.0 - (-total).exp();
        IdentityScore(Confidence::clamp(score))
    }
}

/// Two optional strings match iff both are present, NON-EMPTY after trim, and ASCII-case-
/// insensitively equal. The non-empty guard is load-bearing: a blank/whitespace key (`Some("")`,
/// a ubiquitous connector/scrape encoding of "missing") must NOT count as an exact-key match, or
/// two people with no real key would auto-merge (the §2 wrong-person tort/FTC risk).
fn opt_eq_ci(a: &Option<String>, b: &Option<String>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => {
            let (x, y) = (x.trim(), y.trim());
            !x.is_empty() && x.eq_ignore_ascii_case(y)
        }
        _ => false,
    }
}

/// Two names match iff both are present and equal after trim + case-fold.
fn name_match(a: &Option<String>, b: &Option<String>) -> bool {
    opt_eq_ci(a, b)
}
