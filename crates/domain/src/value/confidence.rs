//! Confidence — a bounded, deterministically-orderable probability.
//!
//! Stored as `f64` but every constructor rounds to a fixed 1e-6 grid, and `Ord` uses
//! `f64::total_cmp`, so ordering and serialization are cross-platform stable — a raw `f64` must
//! never appear in an ordering key (ARCHITECTURE §3 float-nondeterminism trap).

use core::cmp::Ordering;

use crate::error::DomainError;

/// A confidence in `[0.0, 1.0]`, rounded to a 1e-6 grid.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Confidence(f64);

impl Confidence {
    const SCALE: f64 = 1_000_000.0;

    /// Construct a confidence, rejecting NaN/inf and out-of-range values.
    pub fn new(v: f64) -> Result<Self, DomainError> {
        if !v.is_finite() || !(0.0..=1.0).contains(&v) {
            return Err(DomainError::InvalidConfidence);
        }
        Ok(Self(Self::round(v)))
    }

    /// Saturating construction: NaN => 0.0, otherwise clamped to `[0,1]`, then rounded.
    #[must_use]
    pub fn clamp(v: f64) -> Self {
        let c = if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) };
        Self(Self::round(c))
    }

    /// The certain value (1.0).
    #[must_use]
    pub fn certain() -> Self {
        Self(1.0)
    }

    /// The underlying value.
    #[must_use]
    pub fn value(self) -> f64 {
        self.0
    }

    fn round(v: f64) -> f64 {
        // `+ 0.0` normalizes -0.0 to +0.0 (leaving every other finite value unchanged) so the
        // derived `PartialEq` and the `total_cmp` `Ord` stay consistent and serialization is
        // canonical ("0.0", never "-0.0").
        (v * Self::SCALE).round() / Self::SCALE + 0.0
    }
}

// The 1e-6 rounding at construction means two `Confidence`es are equal iff their grid points match;
// total_cmp gives a total order with no NaN surprises (NaN can never be constructed).
impl Eq for Confidence {}

impl Ord for Confidence {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

impl PartialOrd for Confidence {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
