//! P4 enrichment fakes + fixtures: `FakeEnricher` (a deterministic `LLMEnricher`) + canned
//! span-grounded outputs. The real `AzureFoundryEnricher` (slice B) passes the SAME
//! `llm_enricher_contract` over wiremock, so the fake cannot drift.

use application::{Chunk, ChunkContext, Chunker, EnricherError, LLMEnricher};
use async_trait::async_trait;
use domain::enrichment::output::{EntityKind, LocalId};
use domain::value::datum::Field;
use domain::value::span::SourceSpan;
use domain::{
    Confidence, CritiqueVerdict, DriftProvenance, ExtractedEntity, PassAOutput, PassBOutput,
    Polarity, PromptId, RawDatum, RawEdge, ReasoningEffort, Relation, SchemaVersion, Sha256Digest,
    Verbosity, compute_coverage,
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

    /// A fully-scripted enricher (fixed Pass A + Pass B + drift) — for rich golden fixtures.
    #[must_use]
    pub fn scripted(pass_a: PassAOutput, pass_b: PassBOutput, drift: DriftProvenance) -> Self {
        Self {
            pass_a: Ok(pass_a),
            pass_b: Ok(pass_b),
            drift,
        }
    }

    /// A per-pass-scriptable enricher (e.g. Pass A succeeds but Pass B fails) — for asserting the
    /// pipeline's "absence != clean" handling of a partial failure.
    #[must_use]
    pub fn from_results(
        pass_a: Result<PassAOutput, EnricherError>,
        pass_b: Result<PassBOutput, EnricherError>,
        drift: DriftProvenance,
    ) -> Self {
        Self {
            pass_a,
            pass_b,
            drift,
        }
    }
}

/// The canonical single-chunk synthetic "Ada Lovelace" text the P4 goldens extract over. Includes a
/// protected-class attribute (`religion`) so the `compliant` profile has something to redact.
pub const ADA_FULL_TEXT: &str = "Ada Lovelace is a mathematician at the Analytical Engine Company. She studied at the University of London and is skilled in mathematics. Her religion is Anglican. She collaborated with Charles Babbage.";

fn span_of(text: &str, substr: &str) -> SourceSpan {
    let start = text
        .find(substr)
        .expect("fixture substring present in ADA_FULL_TEXT");
    SourceSpan::new(start, start + substr.len(), substr).expect("valid span")
}

/// A rich, span-grounded Pass A output over [`ADA_FULL_TEXT`]: two person entities + six datums (one
/// protected-class `religion` datum) — every quote verbatim, so `verify_span` passes Exact.
#[must_use]
pub fn ada_pass_a() -> PassAOutput {
    let t = ADA_FULL_TEXT;
    let ada = ExtractedEntity {
        local_id: LocalId(1),
        kind: EntityKind::Person,
        display: "Ada Lovelace".to_string(),
        platform: None,
        handle: None,
    };
    let babbage = ExtractedEntity {
        local_id: LocalId(2),
        kind: EntityKind::Person,
        display: "Charles Babbage".to_string(),
        platform: None,
        handle: None,
    };
    let datum = |field: Field, value: &str, conf: f64| RawDatum {
        subject_local_id: LocalId(1),
        field,
        value: value.to_string(),
        value_normalized: None,
        span: span_of(t, value),
        confidence: Confidence::clamp(conf),
        polarity: Polarity::Asserted,
    };
    let datums = vec![
        datum(Field::Name, "Ada Lovelace", 0.98),
        datum(Field::Title, "mathematician", 0.90),
        datum(Field::Employer, "Analytical Engine Company", 0.85),
        datum(Field::University, "University of London", 0.80),
        datum(Field::Skill, "mathematics", 0.75),
        datum(Field::Other("religion".into()), "Anglican", 0.60),
    ];
    let mapped: Vec<SourceSpan> = datums.iter().map(|d| d.span.clone()).collect();
    let coverage = compute_coverage(t, &mapped, false);
    PassAOutput {
        entities: vec![ada, babbage],
        datums,
        residual: vec![],
        coverage,
    }
}

/// The Ada Pass B: a single collaboration edge, span-grounded.
#[must_use]
pub fn ada_pass_b() -> PassBOutput {
    let edge = RawEdge {
        src_local_id: LocalId(1),
        dst_local_id: LocalId(2),
        relation: Relation::Other("collaborated".into()),
        directed: false,
        span: span_of(ADA_FULL_TEXT, "collaborated with Charles Babbage"),
        confidence: Confidence::clamp(0.70),
    };
    PassBOutput { edges: vec![edge] }
}

/// A trivial single-chunk chunker for offline pipeline tests (no tokenizer needed).
pub struct FakeChunker;

impl Chunker for FakeChunker {
    fn plan(&self, full_text: &str) -> Vec<Chunk> {
        if full_text.is_empty() {
            return Vec::new();
        }
        vec![Chunk {
            text: full_text.to_string(),
            global_offset_base: 0,
            token_count: full_text.split_whitespace().count(),
        }]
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
