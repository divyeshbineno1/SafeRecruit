//! Azure Foundry adapter config + `ModelDeployment` routing (the Strategy over reasoning vs the
//! non-reasoning golden escape hatch). No secrets: auth is the injected `CredentialProvider`.

use std::time::Duration;

use domain::ReasoningEffort;

/// Whether a deployment is a REASONING model (rejects temperature/top_p/seed/max_tokens; uses
/// reasoning_effort + max_completion_tokens) or a NON-reasoning GOLDEN escape hatch (accepts
/// temperature/seed/max_tokens for best-effort seeded golden recording).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ModelKind {
    /// gpt-5.4 / gpt-5-mini — reasoning-safe request only.
    Reasoning,
    /// gpt-4.1 / gpt-4o — the seeded golden path.
    Golden,
}

impl ModelKind {
    /// The system-message role. Reasoning models take a `developer` role; classic models take
    /// `system`.
    #[must_use]
    pub fn system_role(self) -> &'static str {
        match self {
            ModelKind::Reasoning => "developer",
            ModelKind::Golden => "system",
        }
    }
}

/// A named Azure deployment + its request family.
#[derive(Clone, Debug)]
pub struct ModelDeployment {
    /// The Azure deployment name (goes in the `model` body field on the v1 path).
    pub name: String,
    /// The model family recorded in drift (e.g. "gpt-5.4", "gpt-4.1").
    pub model_family: String,
    /// Reasoning vs golden.
    pub kind: ModelKind,
    /// The reasoning effort to request (reasoning models only).
    pub reasoning_effort: ReasoningEffort,
}

impl ModelDeployment {
    /// The `reasoning_effort` wire value.
    #[must_use]
    pub fn effort_str(&self) -> &'static str {
        match self.reasoning_effort {
            ReasoningEffort::Low => "low",
            ReasoningEffort::Medium => "medium",
            ReasoningEffort::High => "high",
        }
    }
}

/// The Azure Foundry adapter configuration.
#[derive(Clone, Debug)]
pub struct AzureConfig {
    /// The resource endpoint (no trailing `/openai/...`). Injected as the wiremock URI in tests.
    pub endpoint: String,
    /// The api-version recorded in drift provenance (the v1 path needs none on the wire, but we
    /// still record which contract we targeted).
    pub api_version: String,
    /// The Entra token scope.
    pub token_scope: String,
    /// The Pass A/B deployment.
    pub deployment: ModelDeployment,
    /// The optional Pass C critic deployment (gpt-5-mini); Pass C is skipped if `None`.
    pub critic: Option<ModelDeployment>,
    /// `max_completion_tokens` for reasoning calls (sized generously — reasoning tokens count here).
    pub max_completion_tokens: u32,
    /// `max_tokens` for the golden path.
    pub max_tokens: u32,
    /// The golden-path best-effort seed.
    pub seed: u64,
    /// Bounded Azure egress concurrency (>=1).
    pub max_concurrency: usize,
    /// Per-request timeout.
    pub request_timeout: Duration,
    /// Max retries on 429/5xx/timeout before declaring unavailable.
    pub max_retries: usize,
    /// Skip real backoff sleeps (tests / cassette replay) for determinism.
    pub disable_retry_sleep: bool,
    /// Recorded model_version (usually `None` for reasoning models).
    pub model_version: Option<String>,
    /// Recorded system_fingerprint (usually `None`; reasoning models emit null).
    pub system_fingerprint: Option<String>,
}

impl AzureConfig {
    /// The v1 GA chat-completions URL (deployment travels in the `model` body field).
    #[must_use]
    pub fn chat_url(&self) -> String {
        format!(
            "{}/openai/v1/chat/completions",
            self.endpoint.trim_end_matches('/')
        )
    }

    /// An offline/test config pointed at `endpoint` (usually a wiremock URI). Uses the GOLDEN model
    /// kind (so recorded cassettes exercise the seeded, non-reasoning request shape), one-permit
    /// concurrency, no retry sleeps, and a fixed model_version for stable drift snapshots.
    #[must_use]
    pub fn for_tests(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            api_version: "2025-03-01-preview".to_string(),
            token_scope: "https://cognitiveservices.azure.com/.default".to_string(),
            deployment: ModelDeployment {
                name: "gpt-4-1-golden".to_string(),
                model_family: "gpt-4.1".to_string(),
                kind: ModelKind::Golden,
                reasoning_effort: ReasoningEffort::Low,
            },
            critic: None,
            max_completion_tokens: 4000,
            max_tokens: 4000,
            seed: 42,
            max_concurrency: 1,
            request_timeout: Duration::from_secs(5),
            max_retries: 2,
            disable_retry_sleep: true,
            model_version: Some("2025-04-14".to_string()),
            system_fingerprint: Some("fp_golden_test".to_string()),
        }
    }

    /// A reasoning-model config (gpt-5.4) pointed at `endpoint` — the production shape (no seed/temp;
    /// reasoning_effort + max_completion_tokens; model_version/system_fingerprint null). The
    /// deployment `name` is the ACTUAL Azure deployment id (`gpt-5.4`, dotted). Timeouts + token
    /// budgets are LIVE-sized (a reasoning model spends hidden reasoning tokens and takes seconds to
    /// minutes) — the `for_tests` 5s/4000 are wiremock-sized and would abort a real call.
    #[must_use]
    pub fn reasoning(endpoint: impl Into<String>) -> Self {
        Self {
            deployment: ModelDeployment {
                name: "gpt-5.4".to_string(),
                model_family: "gpt-5.4".to_string(),
                kind: ModelKind::Reasoning,
                reasoning_effort: ReasoningEffort::Low,
            },
            model_version: None,
            system_fingerprint: None,
            request_timeout: Duration::from_secs(180),
            max_completion_tokens: 16000,
            max_tokens: 16000,
            max_concurrency: 2,
            ..Self::for_tests(endpoint)
        }
    }
}
