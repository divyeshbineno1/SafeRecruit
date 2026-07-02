//! `AzureEmbedder` contract over wiremock (fully offline): a 200 with 3072 floats yields a 3072-dim
//! Embedding; a wrong dimension is `DimensionMismatch`; every fault (429/5xx/malformed) resolves to
//! `EmbedError::Unavailable` — never a panic, so the pipeline degrades to lexical.

use std::sync::Arc;
use std::time::Duration;

use application::{EmbedError, Embedder};
use out_llm::{AzureEmbedder, EmbedderConfig, EntraTokenCache, StaticCredentialProvider};
use serde_json::json;
use testkit::seams::TestClock;
use time::macros::datetime;
use wiremock::matchers::{method, path_regex};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn token_cache() -> Arc<EntraTokenCache> {
    Arc::new(EntraTokenCache::new(
        Arc::new(StaticCredentialProvider::default()),
        "https://cognitiveservices.azure.com/.default",
        Arc::new(TestClock::fixed(datetime!(2020-01-01 0:00 UTC))),
    ))
}

fn embedder(uri: &str) -> AzureEmbedder {
    let mut cfg = EmbedderConfig::for_endpoint(uri);
    cfg.request_timeout = Duration::from_millis(400);
    AzureEmbedder::new(cfg, token_cache())
}

async fn server_with(response: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path_regex(r".*/embeddings"))
        .respond_with(response)
        .mount(&server)
        .await;
    server
}

fn embedding_body(dim: usize) -> serde_json::Value {
    json!({
        "object": "list",
        "data": [{ "object": "embedding", "index": 0, "embedding": vec![0.01_f32; dim] }],
        "model": "text-embedding-3-large",
        "usage": { "prompt_tokens": 6, "total_tokens": 6 }
    })
}

#[tokio::test]
async fn embeds_to_the_pinned_dimension() {
    let server = server_with(ResponseTemplate::new(200).set_body_json(embedding_body(3072))).await;
    let emb = embedder(&server.uri())
        .embed("Ada Lovelace, mathematician")
        .await
        .unwrap();
    assert_eq!(emb.dimension(), 3072);
}

#[tokio::test]
async fn wrong_dimension_is_a_mismatch() {
    let server = server_with(ResponseTemplate::new(200).set_body_json(embedding_body(1536))).await;
    let err = embedder(&server.uri()).embed("x").await.unwrap_err();
    assert_eq!(
        err,
        EmbedError::DimensionMismatch {
            expected: 3072,
            got: 1536
        }
    );
}

#[tokio::test]
async fn embedder_config_uses_the_classic_dated_path() {
    // Entra-compatible embeddings path = /openai/deployments/{deployment}/embeddings?api-version=...
    let url =
        EmbedderConfig::for_endpoint("https://x.cognitiveservices.azure.com").embeddings_url();
    assert_eq!(
        url,
        "https://x.cognitiveservices.azure.com/openai/deployments/text-embedding-3-large/embeddings?api-version=2024-10-21"
    );
}

async fn assert_unavailable(response: ResponseTemplate) {
    let server = server_with(response).await;
    let err = embedder(&server.uri()).embed("x").await.unwrap_err();
    assert_eq!(err, EmbedError::Unavailable);
}

#[tokio::test]
async fn fault_429_is_unavailable() {
    assert_unavailable(ResponseTemplate::new(429)).await;
}

#[tokio::test]
async fn fault_503_is_unavailable() {
    assert_unavailable(ResponseTemplate::new(503)).await;
}

#[tokio::test]
async fn fault_malformed_body_is_unavailable() {
    assert_unavailable(ResponseTemplate::new(200).set_body_string("{not json")).await;
}
