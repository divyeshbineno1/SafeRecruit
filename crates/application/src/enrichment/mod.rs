//! The enrichment use-case (P4): orchestrate the `LLMEnricher` over a byte-offset `full_text` into a
//! span-grounded, deduped, coverage-reported, drift-provenanced projection — then persist it as a
//! versioned, idempotent extraction run. Pure orchestration over the ports (enricher, chunker,
//! policy gate, extraction repo, clock, ids), so it is deterministic and golden-snapshottable.

mod pipeline;

pub mod normalized;

use std::sync::Arc;

use domain::{
    Coverage, DriftProvenance, Edge, EnrichmentStop, ExtractedEntity, ExtractionRunId,
    FuzzyTolerance, Lang, PersonId, Provenance, Sha256Digest, SourceId, SubjectKey, TenantId,
};

use crate::policy::redaction::Withheld;
use crate::ports::{RunDatum, RunEdge};

pub use pipeline::EnrichmentPipeline;

/// Tunable pipeline policy. Defaults follow the spec's proposed values (coverage floor 0.6, 2
/// re-passes, critic OFF in dev, lenient fuzzy budget).
#[derive(Clone, Copy, Debug)]
pub struct PipelineConfig {
    /// Minimum coverage ratio before a bounded re-pass is triggered.
    pub coverage_floor: f64,
    /// Maximum number of coverage re-passes over residual regions.
    pub max_repasses: u8,
    /// Whether Pass C (the low-confidence critic) runs. Default OFF (cost) — configurable per scan.
    pub enable_critique: bool,
    /// The span-verify fuzzy tolerance.
    pub fuzzy: FuzzyTolerance,
    /// The confidence band (< this) a datum must fall in to be sent to the Pass C critic.
    pub critique_band: f64,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            coverage_floor: 0.6,
            max_repasses: 2,
            enable_critique: false,
            fuzzy: FuzzyTolerance::lenient(),
            critique_band: 0.5,
        }
    }
}

/// The input to one extraction run: an immutable raw + its normalized `full_text` + the base
/// provenance/source context. `full_text` is `Arc<str>` so chunk contexts share it cheaply.
#[derive(Clone)]
pub struct EnrichmentInput {
    /// Owning tenant.
    pub tenant_id: TenantId,
    /// Content address of the raw blob.
    pub raw_sha256: Sha256Digest,
    /// The normalized, byte-offset-addressable text (from P3).
    pub full_text: Arc<str>,
    /// Content address of `full_text`.
    pub full_text_sha256: Sha256Digest,
    /// Detected language, if any.
    pub lang: Option<Lang>,
    /// The stable source key.
    pub source_id: SourceId,
    /// The base provenance/source seam (extractor is overridden per datum to the LLM extractor).
    pub base_provenance: Provenance,
}

/// A resolved entity: the model's chunk-local entity plus the STABLE cross-chunk `subject_key` and the
/// minted `PersonId` its datums/edges reference. Richer than a bare `ExtractedEntity` (which is
/// chunk-local) so the caller can map datums back to subjects and persist edges.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ResolvedEntity {
    /// The minted canonical person id (coarse; full identity resolution is downstream).
    pub person_id: PersonId,
    /// The stable cross-chunk key this entity deduped to.
    pub subject_key: SubjectKey,
    /// The (first-seen) model entity.
    pub entity: ExtractedEntity,
}

/// The serializable result of an extraction run — the projection the CLI/API render and the golden
/// snapshots lock. Absence is explicit (`stopped` + `unavailable` datums), never silent.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct EnrichmentOutcome {
    /// The extraction run id.
    pub run_id: ExtractionRunId,
    /// Resolved entities (with their minted person ids + stable keys).
    pub entities: Vec<ResolvedEntity>,
    /// Span-grounded, deduped datums (may include explicit `unavailable` datums).
    pub datums: Vec<domain::Datum>,
    /// Span-grounded edges.
    pub edges: Vec<Edge>,
    /// Acknowledged-but-unmapped residual spans (losslessness).
    pub residual: Vec<domain::Residual>,
    /// The run's coverage.
    pub coverage: Coverage,
    /// The drift fingerprint (recording seam, always populated).
    pub drift: DriftProvenance,
    /// The explicit stop reason, if any (`None` == ran clean).
    pub stopped: Option<EnrichmentStop>,
    /// Withholding-log entries (protected-class redaction; empty under `dev`).
    pub withheld: Vec<Withheld>,
}

/// The mutable working state of one run, handed to post-extraction [`EnrichmentStage`]s so they can
/// enrich the accumulated datums/edges WITHOUT editing the core pipeline (Chain of Responsibility).
pub struct EnrichmentRunCtx {
    /// Owning tenant.
    pub tenant_id: TenantId,
    /// The drift fingerprint.
    pub drift: DriftProvenance,
    /// The resolved entities.
    pub entities: Vec<ResolvedEntity>,
    /// The accumulated datums + their span verdicts.
    pub datums: Vec<RunDatum>,
    /// The accumulated edges + their span verdicts.
    pub edges: Vec<RunEdge>,
    /// The residual (unmapped) spans.
    pub residual: Vec<domain::Residual>,
}
