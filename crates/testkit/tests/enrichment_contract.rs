//! Runs the shared LLMEnricher contract against the FakeEnricher (happy + failing). Slice B re-runs
//! the SAME contract against the real AzureFoundryEnricher-over-wiremock.

use application::EnricherError;
use testkit::FakeEnricher;
use testkit::contracts::llm_enricher::{CONTRACT_CHUNK, llm_enricher_contract};

#[tokio::test]
async fn fake_enricher_passes_contract() {
    let happy = FakeEnricher::grounded(CONTRACT_CHUNK);
    let failing = FakeEnricher::failing(EnricherError::RateLimited { retry_after: None });
    llm_enricher_contract(&happy, &failing).await;
}

#[tokio::test]
async fn every_enricher_error_projects_to_a_cause() {
    // Each non-Truncated EnricherError maps to an UnavailableCause -> unavailable datum (never panic).
    let errs = [
        EnricherError::RateLimited { retry_after: None },
        EnricherError::Timeout,
        EnricherError::ServerError(503),
        EnricherError::MalformedJson,
        EnricherError::SchemaValidation(vec!["missing".into()]),
        EnricherError::ContentFilter,
        EnricherError::TokenAcquisition("no az login".into()),
    ];
    for e in errs {
        let cause = e.to_cause().expect("non-Truncated error has a cause");
        // The cause projects further onto a P1 datum-level reason (total).
        let _ = domain::to_datum_unavailable(&cause);
    }
    // Truncated is the one variant with no immediate cause (drives a re-pass).
    assert!(EnricherError::Truncated.to_cause().is_none());
}
