//! Pass A/B/C output value objects + the stable cross-chunk keys. `RawDatum`/`RawEdge` carry
//! CHUNK-RELATIVE spans (rebased + verified by the pipeline). Dedup keys are `String`-backed so they
//! are valid `BTreeMap` keys — deterministic iteration is a hard requirement for stable goldens.
//! REUSES P1's `Field`/`Relation`/`Platform`/`Confidence`/`Polarity`/`SourceSpan` (never redefined).

use crate::value::confidence::Confidence;
use crate::value::datum::{Field, Polarity};
use crate::value::edge::Relation;
use crate::value::identity::Platform;
use crate::value::span::SourceSpan;

use super::coverage::{Coverage, Residual};

/// The chunk-local id the model assigns to an entity (differs per chunk; NOT stable across chunks).
#[derive(
    Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct LocalId(pub u32);

/// The kind of an extracted entity.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    /// A person.
    Person,
    /// An organization/employer/school.
    Organization,
    /// A place/location.
    Location,
    /// Anything else.
    Other(Box<str>),
}

/// An entity the model surfaced from a chunk.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct ExtractedEntity {
    /// Chunk-local id.
    pub local_id: LocalId,
    /// Entity kind.
    pub kind: EntityKind,
    /// Display name/label.
    pub display: String,
    /// Platform, if this entity is a platform account.
    pub platform: Option<Platform>,
    /// Handle, if known.
    pub handle: Option<String>,
}

/// A raw (pre-persistence) datum: a `(subject, field, value)` claim + a chunk-relative span.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct RawDatum {
    /// The subject entity (chunk-local).
    pub subject_local_id: LocalId,
    /// The attribute.
    pub field: Field,
    /// The raw value.
    pub value: String,
    /// A normalized form for dedup, if the model provided one.
    pub value_normalized: Option<String>,
    /// The chunk-relative grounding span.
    pub span: SourceSpan,
    /// Confidence.
    pub confidence: Confidence,
    /// Asserted / negated / uncertain (toxicity-as-evidence keeps negated/uncertain).
    pub polarity: Polarity,
}

/// Pass A output for one chunk.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct PassAOutput {
    /// Entities surfaced.
    pub entities: Vec<ExtractedEntity>,
    /// Datums with chunk-relative spans.
    pub datums: Vec<RawDatum>,
    /// Acknowledged-but-unmapped spans (losslessness).
    pub residual: Vec<Residual>,
    /// Self-reported coverage.
    pub coverage: Coverage,
}

/// A raw edge between two Pass A entities.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct RawEdge {
    /// Source entity (chunk-local).
    pub src_local_id: LocalId,
    /// Destination entity (chunk-local).
    pub dst_local_id: LocalId,
    /// The relation.
    pub relation: Relation,
    /// Whether the edge is directed.
    pub directed: bool,
    /// The chunk-relative grounding span.
    pub span: SourceSpan,
    /// Confidence.
    pub confidence: Confidence,
}

/// Pass B output for one chunk.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct PassBOutput {
    /// Edges among the entities.
    pub edges: Vec<RawEdge>,
}

/// A reference to a datum the critic (Pass C) judged.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct SpanRef {
    /// The subject entity.
    pub subject_local_id: LocalId,
    /// The field.
    pub field: Field,
}

/// The critic's verdict on one low-confidence datum.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct CritiqueVerdict {
    /// Which datum.
    pub target: SpanRef,
    /// Whether the claim is upheld.
    pub upheld: bool,
    /// The critic-adjusted confidence.
    pub adjusted_confidence: Confidence,
}

/// A stable, cross-chunk subject key (dedups the same entity mentioned in two chunks).
#[derive(
    Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct SubjectKey(pub String);

/// A BTreeMap-friendly dedup key over `(subject, field, value_normalized)`.
#[derive(
    Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct DedupKey(pub String);

fn platform_key(p: &Platform) -> &str {
    match p {
        Platform::Instagram => "instagram",
        Platform::LinkedIn => "linkedin",
        Platform::X => "x",
        Platform::TikTok => "tiktok",
        Platform::PublicWeb => "public_web",
        Platform::Other(s) => s,
    }
}

/// A field's stable string key (the domain has no `serde_json`, so match by hand).
fn field_key(f: &Field) -> &str {
    match f {
        Field::Name => "name",
        Field::Handle => "handle",
        Field::Employer => "employer",
        Field::University => "university",
        Field::Skill => "skill",
        Field::Title => "title",
        Field::Location => "location",
        Field::Bio => "bio",
        Field::Reference => "reference",
        Field::Other(s) => s,
    }
}

fn casefold_ws(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// The stable cross-chunk key for an entity: normalized `(platform, handle)` when present, else the
/// casefolded/whitespace-collapsed display — NOT the per-chunk `LocalId`. The two branches are
/// namespace-tagged with a `\u{1}` discriminator (`h`/`d`) that a normal display cannot contain, so a
/// display like `"linkedin:ada"` can NEVER collide with a real `(linkedin, ada)` handle — a collision
/// here would silently merge two subjects BEFORE P1's confidence-scored identity resolution.
#[must_use]
pub fn subject_key(entity: &ExtractedEntity) -> SubjectKey {
    match (&entity.platform, &entity.handle) {
        (Some(p), Some(h)) if !h.trim().is_empty() => SubjectKey(format!(
            "h\u{1}{}\u{1}{}",
            platform_key(p),
            h.trim().to_lowercase()
        )),
        _ => SubjectKey(format!("d\u{1}{}", casefold_ws(&entity.display))),
    }
}

/// The dedup key for a datum. `\u{1}` (a non-textual separator) joins the parts so distinct fields
/// cannot collide with a value.
#[must_use]
pub fn dedup_key(subject: &SubjectKey, field: &Field, value_normalized: &str) -> DedupKey {
    DedupKey(format!(
        "{}\u{1}{}\u{1}{}",
        subject.0,
        field_key(field),
        casefold_ws(value_normalized)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(
        local: u32,
        display: &str,
        platform: Option<Platform>,
        handle: Option<&str>,
    ) -> ExtractedEntity {
        ExtractedEntity {
            local_id: LocalId(local),
            kind: EntityKind::Person,
            display: display.into(),
            platform,
            handle: handle.map(str::to_string),
        }
    }

    #[test]
    fn subject_key_is_chunk_independent() {
        // Same person, different chunk-local ids -> same SubjectKey.
        let a = entity(1, "Ada Lovelace", Some(Platform::LinkedIn), Some("ada"));
        let b = entity(7, "ADA  LOVELACE", Some(Platform::LinkedIn), Some("Ada"));
        assert_eq!(subject_key(&a), subject_key(&b));
    }

    #[test]
    fn subject_key_falls_back_to_display() {
        let a = entity(1, "Ada  Lovelace", None, None);
        let b = entity(2, "ada lovelace", None, None);
        assert_eq!(subject_key(&a), subject_key(&b));
    }

    #[test]
    fn subject_key_namespaces_handle_vs_display_no_collision() {
        // A display that LOOKS like a "platform:handle" must NOT collide with the real handle.
        let real_handle = entity(1, "Ada Lovelace", Some(Platform::LinkedIn), Some("ada"));
        let lookalike_display = entity(2, "linkedin:ada", None, None);
        assert_ne!(
            subject_key(&real_handle),
            subject_key(&lookalike_display),
            "handle and display namespaces must be disjoint (wrong-person-merge guard)"
        );
    }

    #[test]
    fn dedup_key_collapses_same_claim_and_separates_fields() {
        let s = SubjectKey("linkedin:ada".into());
        assert_eq!(
            dedup_key(&s, &Field::Employer, "Analytical  Engine Co"),
            dedup_key(&s, &Field::Employer, "analytical engine co")
        );
        assert_ne!(
            dedup_key(&s, &Field::Employer, "x"),
            dedup_key(&s, &Field::Title, "x"),
            "different fields never collide"
        );
    }
}
