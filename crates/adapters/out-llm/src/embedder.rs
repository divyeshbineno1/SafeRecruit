//! `AzureEmbedder` — P5's `Embedder` over Azure text-embedding-3-large, reusing P4's `EntraTokenCache`
//! and a pooled reqwest client. NB: embeddings must use the CLASSIC dated path
//! (`/openai/deployments/{deployment}/embeddings?api-version=...`); the v1 GA path the chat enricher
//! uses does NOT accept Entra auth for embeddings (Azure limitation). Every failure (429/timeout/5xx/
//! 400/malformed) resolves to `EmbedError::Unavailable` so the pipeline degrades to lexical (never a
//! panic); a wrong returned dimension is `DimensionMismatch` (dimension pinning). Embeddings carry no
//! content filter, so there is no filter-handling branch (unlike the enricher).

use std::sync::Arc;
use std::time::Duration;

use application::{EmbedError, Embedder};
use async_trait::async_trait;
use domain::{Dimension, EmbedderVersion, Embedding, EmbeddingModel};
use serde::{Deserialize, Serialize};

use crate::auth::EntraTokenCache;

/// Config for the Azure embeddings call (its own deployment/api-version, distinct from the chat one).
#[derive(Clone, Debug)]
pub struct EmbedderConfig {
    /// Resource endpoint (injected as the wiremock URI in tests).
    pub endpoint: String,
    /// The embedding deployment name (e.g. "text-embedding-3-large").
    pub deployment: String,
    /// The api-version (classic dated path — 2024-10-21 supports 3-large + dimensions).
    pub api_version: String,
    /// The Entra token scope.
    pub token_scope: String,
    /// The recorded model name.
    pub model: EmbeddingModel,
    /// The pinned dimension (3072).
    pub dimension: u32,
    /// The embedder version tag (bump => full re-embed).
    pub extractor_version: EmbedderVersion,
    /// Per-request timeout.
    pub request_timeout: Duration,
}

impl EmbedderConfig {
    /// The classic dated embeddings URL (Entra-compatible; deployment in the path).
    #[must_use]
    pub fn embeddings_url(&self) -> String {
        format!(
            "{}/openai/deployments/{}/embeddings?api-version={}",
            self.endpoint.trim_end_matches('/'),
            self.deployment,
            self.api_version
        )
    }

    /// The standard text-embedding-3-large (3072-dim, Entra, 2024-10-21) config pointed at `endpoint`
    /// — used by the CLI composition root and by offline wiremock tests alike.
    #[must_use]
    pub fn for_endpoint(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            deployment: "text-embedding-3-large".to_string(),
            api_version: "2024-10-21".to_string(),
            token_scope: "https://cognitiveservices.azure.com/.default".to_string(),
            model: EmbeddingModel("text-embedding-3-large".to_string()),
            dimension: 3072,
            extractor_version: EmbedderVersion("2024-10-21".to_string()),
            request_timeout: Duration::from_secs(10),
        }
    }
}

#[derive(Serialize)]
struct EmbeddingsRequest<'a> {
    input: [&'a str; 1],
    dimensions: u32,
    encoding_format: &'a str,
}

#[derive(Deserialize)]
struct EmbeddingsResponse {
    #[serde(default)]
    data: Vec<EmbeddingDatum>,
}

#[derive(Deserialize)]
struct EmbeddingDatum {
    embedding: Vec<f32>,
}

/// The Azure embeddings adapter.
pub struct AzureEmbedder {
    client: reqwest::Client,
    token: Arc<EntraTokenCache>,
    url: String,
    model: EmbeddingModel,
    version: EmbedderVersion,
    dimension: u32,
}

impl AzureEmbedder {
    /// Wire the embedder over a pooled reqwest client + the shared token cache.
    #[must_use]
    pub fn new(cfg: EmbedderConfig, token: Arc<EntraTokenCache>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(cfg.request_timeout)
            .build()
            .expect("reqwest client builds");
        Self {
            url: cfg.embeddings_url(),
            model: cfg.model,
            version: cfg.extractor_version,
            dimension: cfg.dimension,
            client,
            token,
        }
    }
}

#[async_trait]
impl Embedder for AzureEmbedder {
    fn model(&self) -> &EmbeddingModel {
        &self.model
    }

    fn dimension(&self) -> Dimension {
        Dimension(self.dimension)
    }

    fn extractor_version(&self) -> &EmbedderVersion {
        &self.version
    }

    async fn embed(&self, text: &str) -> Result<Embedding, EmbedError> {
        let bearer = self
            .token
            .bearer()
            .await
            .map_err(|_| EmbedError::Unavailable)?;
        let body = EmbeddingsRequest {
            input: [text],
            dimensions: self.dimension,
            encoding_format: "float",
        };
        let resp = self
            .client
            .post(&self.url)
            .bearer_auth(bearer)
            .json(&body)
            .send()
            .await
            .map_err(|_| EmbedError::Unavailable)?; // timeout/connect/etc.
        if !resp.status().is_success() {
            return Err(EmbedError::Unavailable); // 429/5xx/400 -> degrade, never panic
        }
        let parsed: EmbeddingsResponse = resp.json().await.map_err(|_| EmbedError::Unavailable)?;
        let values = parsed
            .data
            .into_iter()
            .next()
            .ok_or(EmbedError::Unavailable)?
            .embedding;
        let expected = self.dimension as usize;
        if values.len() != expected {
            return Err(EmbedError::DimensionMismatch {
                expected,
                got: values.len(),
            });
        }
        Embedding::new(values).map_err(|_| EmbedError::Unavailable)
    }
}
