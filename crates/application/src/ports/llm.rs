//! The `LLMEnricher` async DRIVEN port — the fakeable Azure boundary. Lives in the application layer
//! (dyn-safe via `async-trait`, held as `Arc<dyn LLMEnricher>`), exactly like P3's `SourceConnector`/
//! `RawStore` — so the domain dep allowlist stays the six sync crates. `trait-variant`/native-AFIT is
//! banned here because RPITIT is not object-safe. Every failure is a typed `EnricherError`; no
//! reqwest/serde_json type crosses inward (ACL).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use domain::{
    CritiqueVerdict, DriftProvenance, ExtractedEntity, Lang, PassAOutput, PassBOutput, RawDatum,
    TenantId, UnavailableCause,
};

/// Per-chunk context handed to the enricher. `chunk_text` is `Arc<str>` (cheap to share across the
/// pass calls); `global_offset_base` is the chunk's BYTE base for Rust-side rebasing.
#[derive(Clone)]
pub struct ChunkContext {
    /// Owning tenant.
    pub tenant_id: TenantId,
    /// The chunk text.
    pub chunk_text: Arc<str>,
    /// The chunk's global byte offset base.
    pub global_offset_base: usize,
    /// Detected language, if any.
    pub lang: Option<Lang>,
    /// The prompt-cache key (content hash) for this chunk.
    pub prompt_cache_key: String,
}

/// The Azure extraction boundary. Pass A = entities+datums+residual+coverage; Pass B = edges; Pass C
/// = optional critic. `drift()` is frozen per configured deployment/prompt/schema.
#[async_trait]
pub trait LLMEnricher: Send + Sync {
    /// Extract entities, datums (chunk-relative spans), residual, and coverage for one chunk.
    async fn extract_pass_a(&self, ctx: &ChunkContext) -> Result<PassAOutput, EnricherError>;

    /// Extract edges among the Pass A entities.
    async fn extract_pass_b(
        &self,
        ctx: &ChunkContext,
        entities: &[ExtractedEntity],
    ) -> Result<PassBOutput, EnricherError>;

    /// Critique the low-confidence datum band (optional Pass C).
    async fn critique(
        &self,
        ctx: &ChunkContext,
        low_conf: &[RawDatum],
    ) -> Result<Vec<CritiqueVerdict>, EnricherError>;

    /// The frozen drift fingerprint for this enricher's configuration.
    fn drift(&self) -> DriftProvenance;
}

/// A typed Azure failure (ACL-flattened — no reqwest/serde type). Every variant except `Truncated`
/// projects to an `UnavailableCause` -> `unavailable` datum; `Truncated` drives a bounded re-pass.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EnricherError {
    /// 429 / rate-limited (backoff exhausted).
    #[error("rate limited")]
    RateLimited {
        /// Server-suggested wait, if any.
        retry_after: Option<Duration>,
    },
    /// The request timed out.
    #[error("timeout")]
    Timeout,
    /// A 5xx server error.
    #[error("server error {0}")]
    ServerError(u16),
    /// The response body was not valid JSON.
    #[error("malformed json")]
    MalformedJson,
    /// The response failed strict-schema re-validation.
    #[error("schema validation failed: {0:?}")]
    SchemaValidation(Vec<String>),
    /// The content filter blocked the request/response.
    #[error("content filter")]
    ContentFilter,
    /// An Entra token could not be acquired.
    #[error("token acquisition failed: {0}")]
    TokenAcquisition(String),
    /// The response was truncated (finish_reason=length).
    #[error("truncated")]
    Truncated,
}

impl EnricherError {
    /// Project onto a fine `UnavailableCause`. `None` for `Truncated` (which drives a re-pass, not an
    /// immediate `unavailable` datum).
    #[must_use]
    pub fn to_cause(&self) -> Option<UnavailableCause> {
        match self {
            Self::RateLimited { .. } => Some(UnavailableCause::RateLimited),
            Self::Timeout => Some(UnavailableCause::Timeout),
            Self::ServerError(status) => Some(UnavailableCause::ServerError { status: *status }),
            Self::MalformedJson => Some(UnavailableCause::MalformedJson),
            Self::SchemaValidation(_) => Some(UnavailableCause::SchemaValidation),
            Self::ContentFilter => Some(UnavailableCause::ContentFilter),
            Self::TokenAcquisition(_) => Some(UnavailableCause::TokenAcquisition),
            Self::Truncated => None,
        }
    }
}
