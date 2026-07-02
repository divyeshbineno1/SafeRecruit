//! Datum — a single `(subject, field)` claim carrying mandatory provenance + confidence.
//! Absence is explicit (`DatumValue::Unavailable`) so a blocked source can never look like a clean
//! empty result. Negated/uncertain evidence is a first-class `Polarity`, never dropped.

use crate::ids::{DatumId, IdentityId, PersonId, TenantId};
use crate::value::confidence::Confidence;
use crate::value::provenance::{Provenance, Timestamp};
use crate::value::span::SourceSpan;

/// Whether a claim is asserted, negated, or uncertain. Negated/uncertain are retained as evidence.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Polarity {
    /// The claim is asserted true.
    Asserted,
    /// The claim is explicitly negated.
    Negated,
    /// The claim is uncertain/hedged.
    Uncertain,
}

/// Why a datum is unavailable (absence != clean).
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnavailableReason {
    /// The source blocked/denied access.
    SourceBlocked,
    /// Rate-limited before capture.
    RateLimited,
    /// The fetch timed out.
    Timeout,
    /// A content filter suppressed it.
    ContentFilter,
    /// The subject/field was not found.
    NotFound,
    /// Consent was required and missing.
    ConsentMissing,
}

/// The value of a datum. `Unavailable` is a first-class variant distinguishable from a missing datum.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DatumValue {
    /// A plain text value.
    Text(String),
    /// A raw value plus its normalized form.
    Normalized {
        /// The verbatim value.
        raw: String,
        /// The normalized value.
        normalized: String,
    },
    /// Explicitly unavailable, with a reason.
    Unavailable(UnavailableReason),
}

/// The attribute a datum describes. `Other` is an escape hatch so new attributes need no schema change.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    /// A display/legal name.
    Name,
    /// A platform handle.
    Handle,
    /// An employer.
    Employer,
    /// A university/education.
    University,
    /// A skill.
    Skill,
    /// A job title.
    Title,
    /// A location.
    Location,
    /// A bio/summary.
    Bio,
    /// A reference/endorsement.
    Reference,
    /// Any other attribute.
    Other(Box<str>),
}

/// Valid-time interval (true-in-world). Transaction-time (tx_from/tx_to) is added by the P2 store.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct ValidInterval {
    /// When the claim became true.
    pub from: Timestamp,
    /// When it stopped being true (open-ended if `None`).
    pub to: Option<Timestamp>,
}

/// What a datum is about — a canonical person or a specific platform identity.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectRef {
    /// A canonical person.
    Person(PersonId),
    /// A platform identity.
    Identity(IdentityId),
}

/// A single claim with mandatory provenance/confidence, optional grounding span, and valid-time.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct Datum {
    /// Datum id.
    pub id: DatumId,
    /// Owning tenant (tenant isolation).
    pub tenant: TenantId,
    /// Subject of the claim.
    pub subject: SubjectRef,
    /// The attribute.
    pub field: Field,
    /// The value (possibly `Unavailable`).
    pub value: DatumValue,
    /// Asserted / negated / uncertain.
    pub polarity: Polarity,
    /// Confidence in the claim (recording seam, always present).
    pub confidence: Confidence,
    /// Full provenance chain (recording seam, always present).
    pub provenance: Provenance,
    /// Optional grounding span into the source text.
    pub source_span: Option<SourceSpan>,
    /// Valid-time interval.
    pub valid_time: ValidInterval,
}
