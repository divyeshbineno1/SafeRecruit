//! P4 enrichment fakes + fixtures: `FakeEnricher` (a deterministic `LLMEnricher`) + canned
//! span-grounded outputs. The real `AzureFoundryEnricher` (slice B) passes the SAME
//! `llm_enricher_contract` over wiremock, so the fake cannot drift.

use application::{ChunkContext, EnricherError, LLMEnricher};
use async_trait::async_trait;
use domain::enrichment::output::{EntityKind, LocalId};
use domain::value::datum::Field;
use domain::value::span::SourceSpan;
use domain::{
    Confidence, CritiqueVerdict, DriftProvenance, ExtractedEntity, PassAOutput, PassBOutput,
    Polarity, PromptId, RawDatum, ReasoningEffort, SchemaVersion, Sha256Digest, Verbosity,
};

/// A frozen drift fingerprint for offline runs (golden-deployment shape: non-reasoning, versionful).
#[must_use]
pub fn sample_drift() -> DriftProvenance {
    DriftProvenance {
        model: "gpt-4.1-golden".to_string(),
        model_version: Some("2025-04-14".to_string()),
        system_fingerprint: Some("fp_test".to_string()),
        prompt_id: PromptId("pass_a.v1".to_string()),
        prompt_sha256: Sha256Digest::from_bytes([0x11; 32]),
        schema_version: SchemaVersion("v1".to_string()),
        schema_sha256: Sha256Digest::from_bytes([0x22; 32]),
        api_version: "2025-03-01-preview".to_string(),
        deployment: "gpt-4-1-golden".to_string(),
        reasoning_effort: ReasoningEffort::Low,
        verbosity: Verbosity::Low,
    }
}

/// A deterministic, span-grounded Pass A output over `chunk`: a Name datum grounded at the chunk's
/// first word (so `verify_span` passes against the same text the contract feeds in).
#[must_use]
pub fn sample_pass_a(chunk: &str) -> PassAOutput {
    let first = chunk.split_whitespace().next().unwrap_or("");
    let start = chunk.find(first).unwrap_or(0);
    let span = SourceSpan::new(start, start + first.len(), first).unwrap();
    let entity = ExtractedEntity {
        local_id: LocalId(1),
        kind: EntityKind::Person,
        display: first.to_string(),
        platform: None,
        handle: None,
    };
    let datum = RawDatum {
        subject_local_id: LocalId(1),
        field: Field::Name,
        value: first.to_string(),
        value_normalized: None,
        span: span.clone(),
        confidence: Confidence::clamp(0.9),
        polarity: Polarity::Asserted,
    };
    let coverage = domain::compute_coverage(chunk, &[span], true);
    PassAOutput {
        entities: vec![entity],
        datums: vec![datum],
        residual: vec![],
        coverage,
    }
}

/// A scripted enricher: returns fixed Pass A/B outputs, or a fixed error for every call.
pub struct FakeEnricher {
    pass_a: Result<PassAOutput, EnricherError>,
    pass_b: Result<PassBOutput, EnricherError>,
    drift: DriftProvenance,
}

impl FakeEnricher {
    /// A happy enricher grounded in `chunk`.
    #[must_use]
    pub fn grounded(chunk: &str) -> Self {
        Self {
            pass_a: Ok(sample_pass_a(chunk)),
            pass_b: Ok(PassBOutput { edges: vec![] }),
            drift: sample_drift(),
        }
    }

    /// An enricher that fails every extraction with `err`.
    #[must_use]
    pub fn failing(err: EnricherError) -> Self {
        Self {
            pass_a: Err(err.clone()),
            pass_b: Err(err),
            drift: sample_drift(),
        }
    }
}

#[async_trait]
impl LLMEnricher for FakeEnricher {
    async fn extract_pass_a(&self, _ctx: &ChunkContext) -> Result<PassAOutput, EnricherError> {
        self.pass_a.clone()
    }

    async fn extract_pass_b(
        &self,
        _ctx: &ChunkContext,
        _entities: &[ExtractedEntity],
    ) -> Result<PassBOutput, EnricherError> {
        self.pass_b.clone()
    }

    async fn critique(
        &self,
        _ctx: &ChunkContext,
        _low_conf: &[RawDatum],
    ) -> Result<Vec<CritiqueVerdict>, EnricherError> {
        Ok(vec![])
    }

    fn drift(&self) -> DriftProvenance {
        self.drift.clone()
    }
}
