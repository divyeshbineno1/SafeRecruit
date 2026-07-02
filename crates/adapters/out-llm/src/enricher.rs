//! `AzureFoundryEnricher` — the reqwest transport implementing `application::LLMEnricher`. Owns the
//! reasoning-safe request, jsonschema re-validation of every response, `EnricherError` mapping of
//! every fault (429/timeout/5xx/malformed/schema-invalid/content-filter/truncated), a `tokio::Semaphore`
//! egress bound, and bounded `backon` retry (jitter off; sleeps disabled under cassette replay). The
//! offline path injects a `StaticCredentialProvider`; the `live` path uses the Azure CLI credential.

use std::sync::Arc;
use std::time::Duration;

use application::{ChunkContext, EnricherError, LLMEnricher};
use async_trait::async_trait;
use backon::{ExponentialBuilder, Retryable};
use domain::{
    CritiqueVerdict, DriftProvenance, ExtractedEntity, PassAOutput, PassBOutput, RawDatum,
    Verbosity,
};
use jsonschema::Validator;
use serde_json::Value;
use tokio::sync::Semaphore;

use crate::auth::EntraTokenCache;
use crate::config::{AzureConfig, ModelDeployment};
use crate::credential::AuthError;
use crate::prompt::{self, Prompt};
use crate::strict_schema::{StrictSchema, StrictSchemaError, strict_schema_for};
use crate::wire::{ChatResponse, ErrorEnvelope};
use crate::{acl, request};

/// The Azure Foundry structured-extraction adapter.
pub struct AzureFoundryEnricher {
    client: reqwest::Client,
    token: Arc<EntraTokenCache>,
    url: String,
    cfg: AzureConfig,
    pass_a: Prompt,
    pass_b: Prompt,
    pass_c: Prompt,
    schema_a: StrictSchema,
    schema_b: StrictSchema,
    schema_c: StrictSchema,
    validator_a: Validator,
    validator_b: Validator,
    validator_c: Validator,
    semaphore: Arc<Semaphore>,
}

impl AzureFoundryEnricher {
    /// Build the enricher: strict schemas + compiled validators + prompts + a pooled reqwest client
    /// plus the egress semaphore. Fails only if a committed DTO cannot be strictified — a build-time
    /// bug the strict-schema unit test catches.
    pub fn new(cfg: AzureConfig, token: Arc<EntraTokenCache>) -> Result<Self, StrictSchemaError> {
        let client = reqwest::Client::builder()
            .timeout(cfg.request_timeout)
            .build()
            .expect("reqwest client builds");
        let url = cfg.chat_url();
        let schema_a = strict_schema_for::<crate::dtos::PassADto>("v1")?;
        let schema_b = strict_schema_for::<crate::dtos::PassBDto>("v1")?;
        let schema_c = strict_schema_for::<crate::dtos::PassCDto>("v1")?;
        let validator_a =
            jsonschema::validator_for(&schema_a.json).expect("strict schema A compiles");
        let validator_b =
            jsonschema::validator_for(&schema_b.json).expect("strict schema B compiles");
        let validator_c =
            jsonschema::validator_for(&schema_c.json).expect("strict schema C compiles");
        let semaphore = Arc::new(Semaphore::new(cfg.max_concurrency.max(1)));
        Ok(Self {
            client,
            token,
            url,
            pass_a: prompt::pass_a(),
            pass_b: prompt::pass_b(),
            pass_c: prompt::pass_c(),
            schema_a,
            schema_b,
            schema_c,
            validator_a,
            validator_b,
            validator_c,
            semaphore,
            cfg,
        })
    }

    /// One retry-wrapped, concurrency-bounded call returning a jsonschema-validated response `Value`.
    #[allow(clippy::too_many_arguments)]
    async fn call<'a>(
        &'a self,
        deployment: &'a ModelDeployment,
        system: &'a str,
        user: &'a str,
        schema: &'a StrictSchema,
        validator: &'a Validator,
        name: &'a str,
        cache_key: &'a str,
    ) -> Result<Value, EnricherError> {
        let _permit = self
            .semaphore
            .acquire()
            .await
            .map_err(|_| EnricherError::ServerError(0))?;
        let backoff = ExponentialBuilder::default()
            .with_max_times(self.cfg.max_retries)
            .with_min_delay(Duration::from_millis(50));
        let disable = self.cfg.disable_retry_sleep;
        (|| self.attempt(deployment, system, user, schema, validator, name, cache_key))
            .retry(backoff)
            .when(is_retryable)
            .sleep(move |d: Duration| async move {
                if !disable {
                    tokio::time::sleep(d).await;
                }
            })
            .await
    }

    /// A single HTTP round-trip: build -> POST -> classify status -> parse -> jsonschema-validate.
    #[allow(clippy::too_many_arguments)]
    async fn attempt(
        &self,
        deployment: &ModelDeployment,
        system: &str,
        user: &str,
        schema: &StrictSchema,
        validator: &Validator,
        name: &str,
        cache_key: &str,
    ) -> Result<Value, EnricherError> {
        let bearer = self
            .token
            .bearer()
            .await
            .map_err(|AuthError::Acquisition(m)| EnricherError::TokenAcquisition(m))?;
        let body = request::build_request(
            deployment,
            system,
            user,
            &schema.json,
            name,
            cache_key,
            &self.cfg,
        );
        let resp = self
            .client
            .post(&self.url)
            .bearer_auth(bearer)
            .json(&body)
            .send()
            .await
            .map_err(|e| acl::classify_reqwest(&e))?;

        let status = resp.status();
        match status.as_u16() {
            429 => {
                return Err(EnricherError::RateLimited {
                    retry_after: retry_after(&resp),
                });
            }
            code if (500..=599).contains(&code) => return Err(EnricherError::ServerError(code)),
            400 => {
                let env: ErrorEnvelope = resp.json().await.unwrap_or_default();
                if env.error.code.as_deref() == Some("content_filter") {
                    return Err(EnricherError::ContentFilter);
                }
                tracing::warn!(code = ?env.error.code, message = ?env.error.message, "azure 400 rejected the request");
                return Err(EnricherError::ServerError(400));
            }
            code if code != 200 => return Err(EnricherError::ServerError(code)),
            _ => {}
        }

        let envelope: ChatResponse = resp
            .json()
            .await
            .map_err(|_| EnricherError::MalformedJson)?;
        let choice = envelope
            .choices
            .into_iter()
            .next()
            .ok_or(EnricherError::MalformedJson)?;
        match choice.finish_reason.as_deref() {
            Some("length") => return Err(EnricherError::Truncated),
            Some("content_filter") => return Err(EnricherError::ContentFilter),
            _ => {}
        }
        if choice
            .message
            .refusal
            .as_deref()
            .is_some_and(|r| !r.trim().is_empty())
        {
            return Err(EnricherError::ContentFilter);
        }
        let content = choice.message.content.ok_or(EnricherError::MalformedJson)?;
        let value: Value =
            serde_json::from_str(&content).map_err(|_| EnricherError::MalformedJson)?;
        if !validator.is_valid(&value) {
            let errs: Vec<String> = validator
                .iter_errors(&value)
                .map(|e| e.to_string())
                .collect();
            return Err(EnricherError::SchemaValidation(errs));
        }
        Ok(value)
    }
}

#[async_trait]
impl LLMEnricher for AzureFoundryEnricher {
    async fn extract_pass_a(&self, ctx: &ChunkContext) -> Result<PassAOutput, EnricherError> {
        let value = self
            .call(
                &self.cfg.deployment,
                self.pass_a.text,
                ctx.chunk_text.as_ref(),
                &self.schema_a,
                &self.validator_a,
                "pass_a",
                &ctx.prompt_cache_key,
            )
            .await?;
        let dto = serde_json::from_value(value).map_err(|_| EnricherError::MalformedJson)?;
        Ok(acl::map_pass_a(dto))
    }

    async fn extract_pass_b(
        &self,
        ctx: &ChunkContext,
        entities: &[ExtractedEntity],
    ) -> Result<PassBOutput, EnricherError> {
        let mut user = String::from(ctx.chunk_text.as_ref());
        user.push_str("\n\nPASS_A_ENTITIES:\n");
        for e in entities {
            user.push_str(&format!(
                "- local_id={} kind={:?} display={}\n",
                e.local_id.0, e.kind, e.display
            ));
        }
        let value = self
            .call(
                &self.cfg.deployment,
                self.pass_b.text,
                &user,
                &self.schema_b,
                &self.validator_b,
                "pass_b",
                &ctx.prompt_cache_key,
            )
            .await?;
        let dto = serde_json::from_value(value).map_err(|_| EnricherError::MalformedJson)?;
        Ok(acl::map_pass_b(dto))
    }

    async fn critique(
        &self,
        ctx: &ChunkContext,
        low_conf: &[RawDatum],
    ) -> Result<Vec<CritiqueVerdict>, EnricherError> {
        let Some(critic) = &self.cfg.critic else {
            return Ok(Vec::new());
        };
        let mut user = String::from(ctx.chunk_text.as_ref());
        user.push_str("\n\nLOW_CONFIDENCE_DATUMS:\n");
        for d in low_conf {
            user.push_str(&format!(
                "- subject_local_id={} field={:?} value={}\n",
                d.subject_local_id.0, d.field, d.value
            ));
        }
        let value = self
            .call(
                critic,
                self.pass_c.text,
                &user,
                &self.schema_c,
                &self.validator_c,
                "pass_c",
                &ctx.prompt_cache_key,
            )
            .await?;
        let dto = serde_json::from_value(value).map_err(|_| EnricherError::MalformedJson)?;
        Ok(acl::map_pass_c(dto))
    }

    fn drift(&self) -> DriftProvenance {
        DriftProvenance {
            model: self.cfg.deployment.model_family.clone(),
            model_version: self.cfg.model_version.clone(),
            system_fingerprint: self.cfg.system_fingerprint.clone(),
            prompt_id: self.pass_a.id.clone(),
            prompt_sha256: self.pass_a.sha256,
            schema_version: self.schema_a.version.clone(),
            schema_sha256: self.schema_a.sha256,
            api_version: self.cfg.api_version.clone(),
            deployment: self.cfg.deployment.name.clone(),
            reasoning_effort: self.cfg.deployment.reasoning_effort,
            verbosity: Verbosity::Low,
        }
    }
}

/// Retry only transient faults: 429, timeout, and 5xx. Client errors (400 / content-filter /
/// malformed / schema-invalid / truncated) fail fast -> `unavailable`.
fn is_retryable(e: &EnricherError) -> bool {
    match e {
        EnricherError::RateLimited { .. } | EnricherError::Timeout => true,
        EnricherError::ServerError(s) => *s >= 500,
        _ => false,
    }
}

/// Parse the `Retry-After` header (seconds) into a `Duration`, if present + well-formed.
fn retry_after(resp: &reqwest::Response) -> Option<Duration> {
    resp.headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}
