//! The shared `LLMEnricher` contract — run against BOTH `FakeEnricher` AND (slice B) the real
//! `AzureFoundryEnricher`-over-wiremock, so the fake cannot drift. Encodes the phase invariants: a
//! happy Pass A is span-grounded + coverage-bounded + drift-populated; a failing enricher yields a
//! typed error that projects to an `UnavailableCause` (never a panic, never a silent empty).

use std::sync::Arc;

use application::{ChunkContext, LLMEnricher};
use domain::value::span::SourceSpan;
use domain::{FuzzyTolerance, SpanVerdict, TenantId, verify_span};
use uuid::Uuid;

/// The canonical chunk both the fake and the real cassette are grounded in.
pub const CONTRACT_CHUNK: &str =
    "Ada Lovelace was a mathematician who worked on the Analytical Engine.";

fn ctx() -> ChunkContext {
    ChunkContext {
        tenant_id: TenantId(Uuid::from_u128(0xA)),
        chunk_text: Arc::from(CONTRACT_CHUNK),
        global_offset_base: 0,
        lang: None,
        prompt_cache_key: "contract-key".to_string(),
    }
}

/// Exercise a happy + a failing enricher against the phase invariants.
pub async fn llm_enricher_contract(happy: &dyn LLMEnricher, failing: &dyn LLMEnricher) {
    let ctx = ctx();

    // --- happy Pass A: entities + datums, every datum span-grounded, coverage bounded ---
    let out = happy.extract_pass_a(&ctx).await.expect("pass a ok");
    assert!(!out.entities.is_empty(), "pass A surfaces entities");
    assert!(!out.datums.is_empty(), "pass A surfaces datums");
    for d in &out.datums {
        let span = SourceSpan::new(d.span.start, d.span.end, d.span.quote.clone()).unwrap();
        let verdict = verify_span(&ctx.chunk_text, &span, &FuzzyTolerance::lenient());
        assert_ne!(
            verdict,
            SpanVerdict::NotFound,
            "every persisted datum must be span-grounded in full_text (field {:?})",
            d.field
        );
    }
    // A real coverage invariant (catches an adapter reporting chars_mapped > chars_total).
    assert!(
        out.coverage.chars_mapped <= out.coverage.chars_total,
        "coverage: chars_mapped ({}) must not exceed chars_total ({})",
        out.coverage.chars_mapped,
        out.coverage.chars_total
    );

    // --- drift recording seam populated ---
    let drift = happy.drift();
    assert!(!drift.model.is_empty(), "drift.model recorded");
    assert!(!drift.deployment.is_empty(), "drift.deployment recorded");

    // --- Pass B is callable over the Pass A entities ---
    happy
        .extract_pass_b(&ctx, &out.entities)
        .await
        .expect("pass b ok");

    // --- failure: a typed error that projects through the FULL chain (never panic, never Ok(empty)) ---
    let err = failing
        .extract_pass_a(&ctx)
        .await
        .expect_err("failing enricher must Err, not Ok(empty)");
    match err.to_cause() {
        // A non-Truncated error must project cause -> P1 datum-level reason (the whole chain works).
        Some(cause) => {
            let _reason = domain::to_datum_unavailable(&cause);
        }
        None => assert!(
            matches!(err, application::EnricherError::Truncated),
            "only Truncated has no UnavailableCause; got {err:?}"
        ),
    }
}
