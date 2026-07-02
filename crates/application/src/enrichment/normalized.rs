//! `NormalizedGraph` — the canonical, deterministic projection of an [`EnrichmentOutcome`] used for
//! golden equality. Because gpt-5.x is non-deterministic (and even the gpt-4.1 golden seed is
//! best-effort), goldens assert on THIS normalized form, never raw bytes: subjects/datums/edges are
//! sorted by stable keys (never UUIDs), confidence is bucketed, and the volatile `system_fingerprint`
//! drift field is excluded. Same fixture + same cassette => byte-identical serialized graph.

use std::collections::BTreeMap;

use domain::value::datum::Field;
use domain::{DatumValue, Polarity, SubjectRef};

use super::EnrichmentOutcome;

/// A snapshot-stable projection of an extraction outcome.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct NormalizedGraph {
    /// Resolved subjects (sorted by stable `subject_key`), each with its datums.
    pub subjects: Vec<NormSubject>,
    /// Datums whose subject is NOT a resolved entity (e.g. `unavailable` evidence), sorted.
    pub unattached: Vec<NormDatum>,
    /// Edges (sorted by endpoint keys + relation).
    pub edges: Vec<NormEdge>,
    /// Residual spans (sorted).
    pub residual: Vec<NormSpan>,
    /// Coverage.
    pub coverage: NormCoverage,
    /// The stable drift subset (volatile `system_fingerprint` excluded).
    pub drift: NormDrift,
    /// The stop reason (`None` == clean).
    pub stopped: Option<String>,
    /// Withholding-log entries (`"reason:predicate"`, sorted).
    pub withheld: Vec<String>,
}

/// A resolved subject + its datums.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct NormSubject {
    /// The stable cross-chunk key.
    pub key: String,
    /// Entity kind.
    pub kind: String,
    /// Display label.
    pub display: String,
    /// Platform, if any.
    pub platform: Option<String>,
    /// Handle, if any.
    pub handle: Option<String>,
    /// This subject's datums, sorted.
    pub datums: Vec<NormDatum>,
}

/// A datum in canonical form.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct NormDatum {
    /// Field key.
    pub field: String,
    /// Rendered value (or `unavailable:<reason>`).
    pub value: String,
    /// Polarity.
    pub polarity: String,
    /// Bucketed confidence (2 dp).
    pub confidence: f64,
    /// Grounding span, if any.
    pub span: Option<NormSpan>,
}

/// A canonical span.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct NormSpan {
    /// Start byte.
    pub start: usize,
    /// End byte.
    pub end: usize,
    /// Verbatim quote.
    pub quote: String,
}

/// A canonical edge (endpoints by stable subject key).
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct NormEdge {
    /// Source subject key.
    pub src: String,
    /// Destination subject key.
    pub dst: String,
    /// Relation.
    pub relation: String,
    /// Directed?
    pub directed: bool,
    /// Bucketed confidence.
    pub confidence: f64,
}

/// Canonical coverage.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct NormCoverage {
    /// Non-whitespace bytes total.
    pub chars_total: usize,
    /// Non-whitespace bytes mapped.
    pub chars_mapped: usize,
    /// Bucketed ratio.
    pub ratio: f64,
    /// Self-reported complete?
    pub self_reported_complete: bool,
}

/// The stable drift subset (excludes the volatile `system_fingerprint`).
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct NormDrift {
    /// Model family.
    pub model: String,
    /// Model version (nullable for reasoning models).
    pub model_version: Option<String>,
    /// Deployment name.
    pub deployment: String,
    /// API version.
    pub api_version: String,
    /// Prompt id.
    pub prompt_id: String,
    /// Prompt content hash (hex).
    pub prompt_sha256: String,
    /// Schema version.
    pub schema_version: String,
    /// Schema content hash (hex).
    pub schema_sha256: String,
    /// Reasoning effort.
    pub reasoning_effort: String,
    /// Verbosity.
    pub verbosity: String,
}

fn bucket(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn field_key(f: &Field) -> String {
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
        Field::Other(s) => s.as_ref(),
    }
    .to_string()
}

fn render_value(v: &DatumValue) -> String {
    match v {
        DatumValue::Text(t) => t.clone(),
        DatumValue::Normalized { raw, normalized } => format!("{raw} | {normalized}"),
        DatumValue::Unavailable(reason) => format!("unavailable:{reason:?}"),
    }
}

fn polarity_str(p: Polarity) -> &'static str {
    match p {
        Polarity::Asserted => "asserted",
        Polarity::Negated => "negated",
        Polarity::Uncertain => "uncertain",
    }
}

impl NormalizedGraph {
    /// Project an outcome into its canonical form.
    #[must_use]
    pub fn from_outcome(o: &EnrichmentOutcome) -> Self {
        // person_id -> subject_key (for grouping datums + labelling edge endpoints).
        let person_key: BTreeMap<_, _> = o
            .entities
            .iter()
            .map(|e| (e.person_id, e.subject_key.0.clone()))
            .collect();

        let mut by_key: BTreeMap<String, Vec<NormDatum>> = BTreeMap::new();
        let mut unattached: Vec<NormDatum> = Vec::new();
        for d in &o.datums {
            let nd = NormDatum {
                field: field_key(&d.field),
                value: render_value(&d.value),
                polarity: polarity_str(d.polarity).to_string(),
                confidence: bucket(d.confidence.value()),
                span: d.source_span.as_ref().map(|s| NormSpan {
                    start: s.start,
                    end: s.end,
                    quote: s.quote.clone(),
                }),
            };
            match &d.subject {
                SubjectRef::Person(pid) if person_key.contains_key(pid) => {
                    by_key.entry(person_key[pid].clone()).or_default().push(nd);
                }
                _ => unattached.push(nd),
            }
        }
        for v in by_key.values_mut() {
            v.sort_by(|a, b| {
                (&a.field, &a.value, &a.polarity).cmp(&(&b.field, &b.value, &b.polarity))
            });
        }
        unattached.sort_by(|a, b| {
            (&a.field, &a.value, &a.polarity).cmp(&(&b.field, &b.value, &b.polarity))
        });

        let mut subjects: Vec<NormSubject> = o
            .entities
            .iter()
            .map(|e| NormSubject {
                key: e.subject_key.0.clone(),
                kind: entity_kind(&e.entity.kind),
                display: e.entity.display.clone(),
                platform: e.entity.platform.as_ref().map(platform_str),
                handle: e.entity.handle.clone(),
                datums: by_key.get(&e.subject_key.0).cloned().unwrap_or_default(),
            })
            .collect();
        subjects.sort_by(|a, b| a.key.cmp(&b.key));

        let mut edges: Vec<NormEdge> = o
            .edges
            .iter()
            .map(|e| NormEdge {
                src: person_key.get(&e.src).cloned().unwrap_or_default(),
                dst: person_key.get(&e.dst).cloned().unwrap_or_default(),
                relation: format!("{:?}", e.relation),
                directed: e.directed,
                confidence: bucket(e.confidence.value()),
            })
            .collect();
        edges.sort_by(|a, b| (&a.src, &a.dst, &a.relation).cmp(&(&b.src, &b.dst, &b.relation)));

        let mut residual: Vec<NormSpan> = o
            .residual
            .iter()
            .map(|r| NormSpan {
                start: r.span.start,
                end: r.span.end,
                quote: r.span.quote.clone(),
            })
            .collect();
        residual.sort_by_key(|s| (s.start, s.end));

        let mut withheld: Vec<String> = o
            .withheld
            .iter()
            .map(|w| format!("{}:{}", w.reason, w.predicate))
            .collect();
        withheld.sort();

        Self {
            subjects,
            unattached,
            edges,
            residual,
            coverage: NormCoverage {
                chars_total: o.coverage.chars_total,
                chars_mapped: o.coverage.chars_mapped,
                ratio: bucket(o.coverage.ratio()),
                self_reported_complete: o.coverage.self_reported_complete,
            },
            drift: NormDrift {
                model: o.drift.model.clone(),
                model_version: o.drift.model_version.clone(),
                deployment: o.drift.deployment.clone(),
                api_version: o.drift.api_version.clone(),
                prompt_id: o.drift.prompt_id.0.clone(),
                prompt_sha256: o.drift.prompt_sha256.to_hex(),
                schema_version: o.drift.schema_version.0.clone(),
                schema_sha256: o.drift.schema_sha256.to_hex(),
                reasoning_effort: format!("{:?}", o.drift.reasoning_effort),
                verbosity: format!("{:?}", o.drift.verbosity),
            },
            stopped: o.stopped.as_ref().map(|s| format!("{s:?}")),
            withheld,
        }
    }
}

fn entity_kind(k: &domain::EntityKind) -> String {
    match k {
        domain::EntityKind::Person => "person".to_string(),
        domain::EntityKind::Organization => "organization".to_string(),
        domain::EntityKind::Location => "location".to_string(),
        domain::EntityKind::Other(s) => format!("other:{s}"),
    }
}

fn platform_str(p: &domain::Platform) -> String {
    match p {
        domain::Platform::Instagram => "instagram".to_string(),
        domain::Platform::LinkedIn => "linkedin".to_string(),
        domain::Platform::X => "x".to_string(),
        domain::Platform::TikTok => "tiktok".to_string(),
        domain::Platform::PublicWeb => "public_web".to_string(),
        domain::Platform::Other(s) => format!("other:{s}"),
    }
}
