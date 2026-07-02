//! The `AzureFoundryEnricher` runs the SAME shared `llm_enricher_contract` as `FakeEnricher` (over
//! wiremock, so the fake cannot drift), plus the fault matrix: every 429/timeout/5xx/malformed/
//! schema-invalid/content-filter/truncated resolves to a typed `EnricherError` (never a panic), and
//! the reasoning request omits temperature/top_p/seed/max_tokens while including reasoning_effort +
//! max_completion_tokens. Fully offline — wiremock serves all Azure I/O.

use std::sync::Arc;
use std::time::Duration;

use application::{ChunkContext, EnricherError, LLMEnricher};
use out_llm::{
    AzureConfig, AzureFoundryEnricher, EntraTokenCache, ModelKind, StaticCredentialProvider,
};
use serde_json::{Value, json};
use testkit::contracts::llm_enricher::{CONTRACT_CHUNK, llm_enricher_contract};
use testkit::seams::TestClock;
use time::macros::datetime;
use uuid::Uuid;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const CHAT_PATH: &str = "/openai/v1/chat/completions";

fn token_cache() -> Arc<EntraTokenCache> {
    Arc::new(EntraTokenCache::new(
        Arc::new(StaticCredentialProvider::default()),
        "https://cognitiveservices.azure.com/.default",
        Arc::new(TestClock::fixed(datetime!(2020-01-01 0:00 UTC))),
    ))
}

fn enricher(uri: &str, kind: ModelKind) -> AzureFoundryEnricher {
    let mut cfg = AzureConfig::for_tests(uri);
    cfg.deployment.kind = kind;
    cfg.request_timeout = Duration::from_millis(400);
    AzureFoundryEnricher::new(cfg, token_cache()).expect("build enricher")
}

fn ctx() -> ChunkContext {
    ChunkContext {
        tenant_id: domain::TenantId(Uuid::from_u128(0xA)),
        chunk_text: Arc::from(CONTRACT_CHUNK),
        global_offset_base: 0,
        lang: None,
        prompt_cache_key: "contract-key".to_string(),
    }
}

/// A Pass A content object grounded in CONTRACT_CHUNK ("Ada Lovelace was a mathematician ...").
fn pass_a_content() -> Value {
    json!({
        "entities": [{"local_id": 1, "kind": "person", "display": "Ada Lovelace", "platform": null, "handle": null}],
        "datums": [
            {"subject_local_id": 1, "field": "name", "value": "Ada Lovelace", "value_normalized": null,
             "start": 0, "end": 12, "quote": "Ada Lovelace", "confidence": 0.95, "polarity": "asserted"},
            {"subject_local_id": 1, "field": "title", "value": "mathematician", "value_normalized": null,
             "start": 19, "end": 32, "quote": "mathematician", "confidence": 0.9, "polarity": "asserted"}
        ],
        "residual": [],
        "coverage": {"chars_total": 100, "chars_mapped": 25, "self_reported_complete": false}
    })
}

/// Wrap structured `content` as the Azure 200 envelope (content arrives as a STRING to second-parse).
fn ok_envelope(content: &Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{
            "index": 0,
            "finish_reason": "stop",
            "message": {"role": "assistant", "content": serde_json::to_string(content).unwrap(), "refusal": null}
        }],
        "system_fingerprint": null,
        "model": "gpt-4.1"
    }))
}

async fn happy_server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(CHAT_PATH))
        .and(body_string_contains(r#""name":"pass_a""#))
        .respond_with(ok_envelope(&pass_a_content()))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(CHAT_PATH))
        .and(body_string_contains(r#""name":"pass_b""#))
        .respond_with(ok_envelope(&json!({"edges": []})))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn azure_enricher_passes_shared_contract() {
    let happy = happy_server().await;
    let failing = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(429))
        .mount(&failing)
        .await;

    let happy_e = enricher(&happy.uri(), ModelKind::Golden);
    let failing_e = enricher(&failing.uri(), ModelKind::Golden);
    // The SAME suite the FakeEnricher passes — anti-drift.
    llm_enricher_contract(&happy_e, &failing_e).await;
}

#[tokio::test]
async fn reasoning_request_omits_forbidden_fields() {
    let server = happy_server().await;
    let e = enricher(&server.uri(), ModelKind::Reasoning);
    e.extract_pass_a(&ctx()).await.expect("pass a ok");

    let reqs = server.received_requests().await.expect("requests recorded");
    let body: Value = serde_json::from_slice(&reqs[0].body).expect("json body");
    // Reasoning-safe: these MUST be absent.
    for forbidden in ["temperature", "top_p", "seed", "max_tokens"] {
        assert!(
            body.get(forbidden).is_none(),
            "{forbidden} must not be sent to a reasoning model"
        );
    }
    // And these MUST be present.
    assert_eq!(body["reasoning_effort"], json!("low"));
    assert!(body.get("max_completion_tokens").is_some());
    assert_eq!(
        body["response_format"]["json_schema"]["strict"],
        json!(true)
    );
}

async fn assert_fault(response: ResponseTemplate, expect: EnricherError) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(response)
        .mount(&server)
        .await;
    let e = enricher(&server.uri(), ModelKind::Golden);
    let err = e
        .extract_pass_a(&ctx())
        .await
        .expect_err("must be an error");
    assert_eq!(
        std::mem::discriminant(&err),
        std::mem::discriminant(&expect),
        "got {err:?}"
    );
    // Every non-Truncated fault projects to an UnavailableCause (never a panic, never Ok(empty)).
    match err.to_cause() {
        Some(_) => {}
        None => assert!(matches!(err, EnricherError::Truncated)),
    }
}

#[tokio::test]
async fn fault_429_is_rate_limited() {
    assert_fault(
        ResponseTemplate::new(429),
        EnricherError::RateLimited { retry_after: None },
    )
    .await;
}

#[tokio::test]
async fn fault_503_is_server_error() {
    assert_fault(ResponseTemplate::new(503), EnricherError::ServerError(503)).await;
}

#[tokio::test]
async fn fault_malformed_body_is_malformed_json() {
    assert_fault(
        ResponseTemplate::new(200).set_body_string("{not json"),
        EnricherError::MalformedJson,
    )
    .await;
}

#[tokio::test]
async fn fault_schema_invalid_content_is_schema_validation() {
    // Valid envelope, but the content JSON has an extra property + missing required -> strict schema
    // re-validation rejects it (nothing enters the domain).
    let bad = json!({"entities": [], "datums": [], "residual": [], "coverage": {"chars_total": 1}, "surprise": 1});
    assert_fault(ok_envelope(&bad), EnricherError::SchemaValidation(vec![])).await;
}

#[tokio::test]
async fn fault_content_filter_finish_reason() {
    let filtered = ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"index": 0, "finish_reason": "content_filter",
                     "message": {"role": "assistant", "content": null, "refusal": null}}]
    }));
    assert_fault(filtered, EnricherError::ContentFilter).await;
}

#[tokio::test]
async fn fault_truncated_length() {
    let truncated = ResponseTemplate::new(200).set_body_json(json!({
        "choices": [{"index": 0, "finish_reason": "length",
                     "message": {"role": "assistant", "content": null, "refusal": null}}]
    }));
    assert_fault(truncated, EnricherError::Truncated).await;
}

#[tokio::test]
async fn fault_400_content_filter_on_input() {
    let blocked = ResponseTemplate::new(400).set_body_json(json!({
        "error": {"code": "content_filter", "message": "The response was filtered"}
    }));
    assert_fault(blocked, EnricherError::ContentFilter).await;
}
