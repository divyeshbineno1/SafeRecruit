//! `cargo run -p cli --example enrich_offline -- [dev|compliant]` — run the P4 enrichment pipeline
//! over the committed synthetic "Ada Lovelace" text entirely from fakes (no network, no `az login`)
//! and print the deterministic `EnrichmentOutcome` JSON: span-grounded datums/edges + residual +
//! coverage + drift provenance + explicit stop. The precursor to P6's `scan --format json`.

use std::sync::Arc;

use application::{EnrichmentInput, EnrichmentPipeline, PipelineConfig, ProfileGate};
use domain::{SourceId, TenantId};
use testkit::{
    ADA_FULL_TEXT, FakeChunker, FakeEnricher, InMemoryExtractionRepo, SeqIdGenerator, ada_pass_a,
    ada_pass_b, sample_drift, sample_provenance, sha256_digest,
};
use uuid::Uuid;

#[tokio::main]
async fn main() {
    let profile = match std::env::args().nth(1).as_deref() {
        Some("compliant") => ProfileGate::compliant(),
        _ => ProfileGate::dev(),
    };

    let pipeline = EnrichmentPipeline::new(
        Arc::new(FakeEnricher::scripted(
            ada_pass_a(),
            ada_pass_b(),
            sample_drift(),
        )),
        Arc::new(FakeChunker),
        Arc::new(profile),
        Arc::new(InMemoryExtractionRepo::new()),
        Arc::new(SeqIdGenerator::starting_at(1_577_836_800_000, 0)),
        vec![],
        PipelineConfig {
            coverage_floor: 0.0,
            max_repasses: 0,
            enable_critique: false,
            ..PipelineConfig::default()
        },
    );

    let input = EnrichmentInput {
        tenant_id: TenantId(Uuid::from_u128(0x0ADA)),
        raw_sha256: sha256_digest(b"raw-ada"),
        full_text: Arc::from(ADA_FULL_TEXT),
        full_text_sha256: sha256_digest(ADA_FULL_TEXT.as_bytes()),
        lang: None,
        source_id: SourceId::new("public_web").expect("source id"),
        base_provenance: sample_provenance(),
    };

    let outcome = pipeline.run(input).await.expect("pipeline runs offline");
    println!(
        "{}",
        serde_json::to_string_pretty(&outcome).expect("serialize outcome")
    );
}
