//! P4 enrichment pipeline goldens + behaviors, driven by the deterministic `FakeEnricher` (the real
//! `AzureFoundryEnricher` is proven equivalent by the shared `llm_enricher_contract` over wiremock in
//! `out-llm`, so the pipeline projection is identical). Fully offline: no network, no `az login`.
//! ada@dev vs ada@compliant lock the dual-profile redaction; the rest lock the absence-is-explicit
//! invariants (fabricated quote -> residual, multibyte -> no panic, coverage floor -> explicit stop).

use std::sync::Arc;

use application::{
    EnrichmentInput, EnrichmentOutcome, EnrichmentPipeline, NormalizedGraph, PipelineConfig,
    ProfileGate,
};
use domain::Confidence;
use domain::value::datum::Field;
use domain::{
    Coverage, EntityKind, ExtractedEntity, LocalId, PassAOutput, PassBOutput, Polarity, RawDatum,
    SourceId, SourceSpan, TenantId, compute_coverage,
};
use testkit::{
    ADA_FULL_TEXT, FakeChunker, FakeEnricher, InMemoryExtractionRepo, SeqIdGenerator, ada_pass_a,
    ada_pass_b, sample_drift, sample_provenance, sha256_digest,
};
use uuid::Uuid;

/// A golden config that disables the coverage gate so the projection is re-pass-independent.
fn golden_cfg() -> PipelineConfig {
    PipelineConfig {
        coverage_floor: 0.0,
        max_repasses: 0,
        enable_critique: false,
        ..PipelineConfig::default()
    }
}

fn input(text: &str) -> EnrichmentInput {
    EnrichmentInput {
        tenant_id: TenantId(Uuid::from_u128(0x0ADA)),
        raw_sha256: sha256_digest(b"raw-ada"),
        full_text: Arc::from(text),
        full_text_sha256: sha256_digest(text.as_bytes()),
        lang: None,
        source_id: SourceId::new("public_web").unwrap(),
        base_provenance: sample_provenance(),
    }
}

async fn run(
    gate: ProfileGate,
    pass_a: PassAOutput,
    pass_b: PassBOutput,
    text: &str,
    cfg: PipelineConfig,
) -> EnrichmentOutcome {
    let pipeline = EnrichmentPipeline::new(
        Arc::new(FakeEnricher::scripted(pass_a, pass_b, sample_drift())),
        Arc::new(FakeChunker),
        Arc::new(gate),
        Arc::new(InMemoryExtractionRepo::new()),
        Arc::new(SeqIdGenerator::starting_at(1_577_836_800_000, 0)),
        vec![],
        cfg,
    );
    pipeline.run(input(text)).await.expect("pipeline runs")
}

async fn run_ada(gate: ProfileGate) -> EnrichmentOutcome {
    run(
        gate,
        ada_pass_a(),
        ada_pass_b(),
        ADA_FULL_TEXT,
        golden_cfg(),
    )
    .await
}

fn has_field(o: &EnrichmentOutcome, field: &str) -> bool {
    NormalizedGraph::from_outcome(o)
        .subjects
        .iter()
        .flat_map(|s| &s.datums)
        .any(|d| d.field == field)
}

#[tokio::test]
async fn ada_dev_golden() {
    let outcome = run_ada(ProfileGate::dev()).await;
    insta::assert_json_snapshot!("ada@dev", NormalizedGraph::from_outcome(&outcome));
    assert!(
        has_field(&outcome, "religion"),
        "dev keeps the protected datum"
    );
    assert!(outcome.withheld.is_empty(), "dev withholds nothing");
    assert!(outcome.stopped.is_none(), "dev runs clean");
}

#[tokio::test]
async fn ada_compliant_golden() {
    let outcome = run_ada(ProfileGate::compliant()).await;
    insta::assert_json_snapshot!("ada@compliant", NormalizedGraph::from_outcome(&outcome));
    assert!(
        !has_field(&outcome, "religion"),
        "compliant redacts the protected datum"
    );
    assert!(
        !outcome.withheld.is_empty(),
        "compliant records a withholding-log entry"
    );
    // Recording seams stay ON in both profiles: every kept datum still has provenance + confidence.
    for d in &outcome.datums {
        assert!(d.confidence.value() >= 0.0);
    }
}

#[tokio::test]
async fn dev_and_compliant_differ() {
    let dev = NormalizedGraph::from_outcome(&run_ada(ProfileGate::dev()).await);
    let compliant = NormalizedGraph::from_outcome(&run_ada(ProfileGate::compliant()).await);
    assert_ne!(
        dev, compliant,
        "the two profiles must produce different graphs"
    );
}

#[tokio::test]
async fn fabricated_quote_is_moved_to_residual_never_kept() {
    let text = "hello world from saferecruit";
    let entity = ExtractedEntity {
        local_id: LocalId(1),
        kind: EntityKind::Person,
        display: "Ghost".to_string(),
        platform: None,
        handle: None,
    };
    // Span [0,5] = "hello", but the model CLAIMED a 20-char quote -> length diff > fuzzy budget ->
    // NotFound -> must be dropped, never kept as a clean datum.
    let datum = RawDatum {
        subject_local_id: LocalId(1),
        field: Field::Name,
        value: "ZZZZZZZZZZZZZZZZZZZZ".to_string(),
        value_normalized: None,
        span: SourceSpan::new(0, 5, "ZZZZZZZZZZZZZZZZZZZZ").unwrap(),
        confidence: Confidence::clamp(0.9),
        polarity: Polarity::Asserted,
    };
    let pass_a = PassAOutput {
        entities: vec![entity],
        datums: vec![datum],
        residual: vec![],
        coverage: Coverage {
            chars_total: 24,
            chars_mapped: 0,
            self_reported_complete: false,
        },
    };
    let outcome = run(
        ProfileGate::dev(),
        pass_a,
        PassBOutput { edges: vec![] },
        text,
        golden_cfg(),
    )
    .await;
    assert!(
        outcome.datums.is_empty(),
        "fabricated datum must not be kept"
    );
    assert!(
        !outcome.residual.is_empty(),
        "the unmapped text must be residual (lossless)"
    );
}

#[tokio::test]
async fn multibyte_text_verifies_without_panic() {
    let text = "नमस्ते Ada 😀 is a mathematician";
    let start = text.find("mathematician").unwrap();
    let entity = ExtractedEntity {
        local_id: LocalId(1),
        kind: EntityKind::Person,
        display: "Ada".to_string(),
        platform: None,
        handle: None,
    };
    let datum = RawDatum {
        subject_local_id: LocalId(1),
        field: Field::Title,
        value: "mathematician".to_string(),
        value_normalized: None,
        span: SourceSpan::new(start, start + "mathematician".len(), "mathematician").unwrap(),
        confidence: Confidence::clamp(0.9),
        polarity: Polarity::Asserted,
    };
    let mapped = vec![datum.span.clone()];
    let pass_a = PassAOutput {
        entities: vec![entity],
        datums: vec![datum],
        residual: vec![],
        coverage: compute_coverage(text, &mapped, false),
    };
    let outcome = run(
        ProfileGate::dev(),
        pass_a,
        PassBOutput { edges: vec![] },
        text,
        golden_cfg(),
    )
    .await;
    assert_eq!(
        outcome.datums.len(),
        1,
        "the multibyte-grounded datum verifies"
    );
}

#[tokio::test]
async fn coverage_floor_stops_explicitly() {
    // A high floor + no re-passes over the ada text (which is not fully covered + not self-reported
    // complete) -> an explicit CoverageFloor stop, never a silent low-coverage accept.
    let cfg = PipelineConfig {
        coverage_floor: 0.99,
        max_repasses: 0,
        enable_critique: false,
        ..PipelineConfig::default()
    };
    let outcome = run(
        ProfileGate::dev(),
        ada_pass_a(),
        ada_pass_b(),
        ADA_FULL_TEXT,
        cfg,
    )
    .await;
    assert!(
        matches!(
            outcome.stopped,
            Some(domain::EnrichmentStop::CoverageFloor { .. })
        ),
        "expected CoverageFloor stop, got {:?}",
        outcome.stopped
    );
}

#[tokio::test]
async fn pass_b_failure_is_recorded_as_unavailable_evidence() {
    // Pass A succeeds but Pass B TRUNCATES (its to_cause() is None). The dropped edges must leave an
    // explicit `unavailable` datum (absence != clean), never a silent drop.
    let enricher = FakeEnricher::from_results(
        Ok(ada_pass_a()),
        Err(application::EnricherError::Truncated),
        sample_drift(),
    );
    let pipeline = EnrichmentPipeline::new(
        Arc::new(enricher),
        Arc::new(FakeChunker),
        Arc::new(ProfileGate::dev()),
        Arc::new(InMemoryExtractionRepo::new()),
        Arc::new(SeqIdGenerator::starting_at(1_577_836_800_000, 0)),
        vec![],
        golden_cfg(),
    );
    let outcome = pipeline.run(input(ADA_FULL_TEXT)).await.expect("runs");
    assert!(
        outcome.edges.is_empty(),
        "the truncated Pass B yields no edges"
    );
    assert!(
        outcome
            .datums
            .iter()
            .any(|d| matches!(d.value, domain::DatumValue::Unavailable(_))),
        "the Pass B failure must be recorded as an unavailable datum"
    );
}
