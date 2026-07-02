//! Survivorship — pick one golden datum per `(subject, field)` via a documented TOTAL order, and
//! rank all candidates. Negated/uncertain evidence is retained in `rank()` but never eligible to
//! become the golden value.

use core::cmp::Reverse;

use crate::ids::DatumId;
use crate::value::confidence::Confidence;
use crate::value::datum::{Datum, Polarity};
use crate::value::provenance::{ExtractorVersion, SourceAuthority, Timestamp};

/// The survivorship sort key. Ordered so that the SMALLEST key is the BEST datum:
/// confidence desc -> source_authority desc -> captured_at desc (newest) -> extractor_version desc
/// -> datum_id asc (deterministic final tiebreak). Every component is a strict total order, so the
/// composite is a strict total order (proven in tests).
type SurvivorshipKey = (
    Reverse<Confidence>,
    Reverse<SourceAuthority>,
    Reverse<Timestamp>,
    Reverse<ExtractorVersion>,
    DatumId,
);

fn key(d: &Datum) -> SurvivorshipKey {
    (
        Reverse(d.confidence),
        Reverse(d.provenance.source_authority),
        Reverse(d.provenance.captured_at),
        Reverse(d.provenance.extractor.version),
        d.id,
    )
}

/// Rank candidates best-first by the survivorship total order. Retains ALL polarities.
#[must_use]
pub fn rank(candidates: &[Datum]) -> Vec<&Datum> {
    let mut ordered: Vec<&Datum> = candidates.iter().collect();
    ordered.sort_by_key(|d| key(d));
    ordered
}

/// The single golden datum: the best `Polarity::Asserted` candidate, or `None` if none is asserted.
/// Negated/uncertain data are never selected (but are retained by `rank`).
#[must_use]
pub fn golden(candidates: &[Datum]) -> Option<&Datum> {
    candidates
        .iter()
        .filter(|d| d.polarity == Polarity::Asserted)
        .min_by(|a, b| key(a).cmp(&key(b)))
}
