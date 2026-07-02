//! Merge routing. Exact-key match -> AutoMerge; otherwise a score band routes to ReviewRequired or
//! NoMerge. Name-only inputs (no non-name exact key) can reach ReviewRequired AT MOST, NEVER
//! AutoMerge — this is enforced structurally here, not by comment.

use crate::value::confidence::Confidence;

use super::scorer::{IdentityFeatures, IdentityScorer};

/// The score thresholds. Invariant: `review_low <= auto`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct MergeThresholds {
    /// The auto band ceiling (only reachable via an exact key).
    pub auto: Confidence,
    /// The review-band floor.
    pub review_low: Confidence,
}

impl MergeThresholds {
    /// Construct thresholds, ordering them so `review_low <= auto` always holds.
    #[must_use]
    pub fn new(review_low: Confidence, auto: Confidence) -> Self {
        let (lo, hi) = if review_low <= auto {
            (review_low, auto)
        } else {
            (auto, review_low)
        };
        Self {
            auto: hi,
            review_low: lo,
        }
    }
}

/// Where a candidate pair routes.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeRouting {
    /// Auto-merge (only via an exact key).
    AutoMerge,
    /// Route to the human review queue.
    ReviewRequired,
    /// Do not merge.
    NoMerge,
}

/// Route a pair. Exact key -> AutoMerge; else score >= review_low -> ReviewRequired; else NoMerge.
/// Because AutoMerge requires an exact key, name-only pairs can never auto-merge regardless of score.
pub fn route(
    a: &IdentityFeatures,
    b: &IdentityFeatures,
    scorer: &dyn IdentityScorer,
    thresholds: &MergeThresholds,
) -> MergeRouting {
    if a.shares_exact_key(b) {
        return MergeRouting::AutoMerge;
    }
    let score = scorer.score(a, b).confidence();
    if score >= thresholds.review_low {
        MergeRouting::ReviewRequired
    } else {
        MergeRouting::NoMerge
    }
}
