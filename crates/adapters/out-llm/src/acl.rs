//! Anti-Corruption Layer: map the wire DTOs to domain value objects, and classify transport faults.
//! No DTO / reqwest / serde_json type crosses inward — the pipeline only ever sees domain types +
//! `EnricherError`. A DTO span that fails validation (`end < start`) is DROPPED here (it can never be
//! byte-verified), never turned into a bogus domain span.

use application::EnricherError;
use domain::value::datum::{Field, Polarity};
use domain::value::edge::Relation;
use domain::value::identity::Platform;
use domain::{
    Confidence, Coverage, CritiqueVerdict, EntityKind, ExtractedEntity, LocalId, PassAOutput,
    PassBOutput, RawDatum, RawEdge, Residual, SourceSpan, SpanRef,
};

use crate::dtos::{
    CoverageDto, CritiqueDto, DatumDto, EdgeDto, EntityDto, PassADto, PassBDto, PassCDto, SpanDto,
};

/// Classify a reqwest transport error. Every pre-response failure (timeout, connect, redirect, body)
/// is transient -> `Timeout` (retryable, then `unavailable`) — never a panic, never a silent success.
pub(crate) fn classify_reqwest(_e: &reqwest::Error) -> EnricherError {
    EnricherError::Timeout
}

/// Map a Pass A DTO to the domain output (dropping any datum/residual whose span is invalid).
pub(crate) fn map_pass_a(dto: PassADto) -> PassAOutput {
    PassAOutput {
        entities: dto.entities.into_iter().map(map_entity).collect(),
        datums: dto.datums.into_iter().filter_map(map_datum).collect(),
        residual: dto.residual.into_iter().filter_map(map_span).collect(),
        coverage: map_coverage(dto.coverage),
    }
}

/// Map a Pass B DTO to domain edges (dropping edges with an invalid span).
pub(crate) fn map_pass_b(dto: PassBDto) -> PassBOutput {
    PassBOutput {
        edges: dto.edges.into_iter().filter_map(map_edge).collect(),
    }
}

/// Map a Pass C DTO to critic verdicts.
pub(crate) fn map_pass_c(dto: PassCDto) -> Vec<CritiqueVerdict> {
    dto.verdicts.into_iter().map(map_critique).collect()
}

fn map_entity(e: EntityDto) -> ExtractedEntity {
    ExtractedEntity {
        local_id: LocalId(e.local_id),
        kind: parse_kind(&e.kind),
        display: e.display,
        platform: e.platform.as_deref().map(parse_platform),
        handle: e.handle,
    }
}

fn map_datum(d: DatumDto) -> Option<RawDatum> {
    let span = SourceSpan::new(d.start as usize, d.end as usize, d.quote).ok()?;
    Some(RawDatum {
        subject_local_id: LocalId(d.subject_local_id),
        field: parse_field(&d.field),
        value: d.value,
        value_normalized: d.value_normalized,
        span,
        confidence: Confidence::clamp(d.confidence),
        polarity: parse_polarity(&d.polarity),
    })
}

fn map_edge(e: EdgeDto) -> Option<RawEdge> {
    let span = SourceSpan::new(e.start as usize, e.end as usize, e.quote).ok()?;
    Some(RawEdge {
        src_local_id: LocalId(e.src_local_id),
        dst_local_id: LocalId(e.dst_local_id),
        relation: parse_relation(&e.relation),
        directed: e.directed,
        span,
        confidence: Confidence::clamp(e.confidence),
    })
}

fn map_span(s: SpanDto) -> Option<Residual> {
    SourceSpan::new(s.start as usize, s.end as usize, s.quote)
        .ok()
        .map(Residual::new)
}

fn map_coverage(c: CoverageDto) -> Coverage {
    Coverage {
        chars_total: c.chars_total as usize,
        chars_mapped: c.chars_mapped as usize,
        self_reported_complete: c.self_reported_complete,
    }
}

fn map_critique(c: CritiqueDto) -> CritiqueVerdict {
    CritiqueVerdict {
        target: SpanRef {
            subject_local_id: LocalId(c.subject_local_id),
            field: parse_field(&c.field),
        },
        upheld: c.upheld,
        adjusted_confidence: Confidence::clamp(c.adjusted_confidence),
    }
}

fn parse_kind(s: &str) -> EntityKind {
    match s {
        "person" => EntityKind::Person,
        "organization" | "org" => EntityKind::Organization,
        "location" | "place" => EntityKind::Location,
        other => EntityKind::Other(other.into()),
    }
}

fn parse_platform(s: &str) -> Platform {
    match s.to_lowercase().as_str() {
        "instagram" => Platform::Instagram,
        "linkedin" => Platform::LinkedIn,
        "x" | "twitter" => Platform::X,
        "tiktok" => Platform::TikTok,
        "public_web" | "web" => Platform::PublicWeb,
        _ => Platform::Other(s.into()),
    }
}

fn parse_field(s: &str) -> Field {
    match s.to_lowercase().as_str() {
        "name" => Field::Name,
        "handle" => Field::Handle,
        "employer" => Field::Employer,
        "university" | "education" => Field::University,
        "skill" => Field::Skill,
        "title" => Field::Title,
        "location" => Field::Location,
        "bio" => Field::Bio,
        "reference" => Field::Reference,
        _ => Field::Other(s.into()),
    }
}

fn parse_relation(s: &str) -> Relation {
    match s.to_lowercase().as_str() {
        "tagged" => Relation::Tagged,
        "mentioned" => Relation::Mentioned,
        "appears_with" => Relation::AppearsWith,
        "follows" => Relation::Follows,
        "employs" => Relation::Employs,
        "studied_with" => Relation::StudiedWith,
        "same_as" => Relation::SameAs,
        _ => Relation::Other(s.into()),
    }
}

fn parse_polarity(s: &str) -> Polarity {
    match s.to_lowercase().as_str() {
        "asserted" => Polarity::Asserted,
        "negated" => Polarity::Negated,
        "uncertain" => Polarity::Uncertain,
        // An UNRECOGNIZED polarity is treated as hedged evidence, never coerced to Asserted — a model
        // synonym/typo of a negation ("denied", "false") must not be silently inverted into a
        // positive fact (negated/uncertain evidence is first-class; AGENTS §8 / P4 §258).
        _ => Polarity::Uncertain,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_polarity_is_conservative_not_asserted() {
        assert_eq!(parse_polarity("asserted"), Polarity::Asserted);
        assert_eq!(parse_polarity("NEGATED"), Polarity::Negated);
        assert_eq!(parse_polarity("uncertain"), Polarity::Uncertain);
        // A negation synonym the model might emit must NOT become an asserted positive fact.
        assert_eq!(parse_polarity("denied"), Polarity::Uncertain);
        assert_eq!(parse_polarity("garbage"), Polarity::Uncertain);
    }

    fn datum_dto(start: u32, end: u32, confidence: f64) -> DatumDto {
        DatumDto {
            subject_local_id: 1,
            field: "skill".into(),
            value: "rust".into(),
            value_normalized: None,
            start,
            end,
            quote: "rust".into(),
            confidence,
            polarity: "asserted".into(),
        }
    }

    #[test]
    fn map_datum_clamps_confidence_and_drops_inverted_span() {
        // Out-of-range confidence is clamped (never rejected).
        let mapped = map_datum(datum_dto(0, 4, 2.0)).expect("valid span maps");
        assert!(mapped.confidence.value() <= 1.0, "confidence clamped");
        // end < start -> SourceSpan::new errs -> the datum is dropped, never a bogus domain span.
        assert!(
            map_datum(datum_dto(9, 2, 0.5)).is_none(),
            "inverted span dropped"
        );
    }
}
