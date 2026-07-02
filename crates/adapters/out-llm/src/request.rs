//! The reasoning-safe request builder. The Strategy split lives here: a REASONING deployment gets
//! `reasoning_effort` + `max_completion_tokens` and leaves temperature/seed/max_tokens `None` (never
//! serialized); a GOLDEN deployment gets `temperature`/`seed`/`max_tokens` for best-effort seeded
//! recording. `verbosity` is NEVER sent (Azure Chat Completions rejects it — recorded in drift only).

use crate::config::{AzureConfig, ModelDeployment, ModelKind};
use crate::wire::{ChatRequest, JsonSchemaSpec, Message, ResponseFormat};

/// Build the chat-completions request for one pass.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_request<'a>(
    deployment: &'a ModelDeployment,
    system: &'a str,
    user: &'a str,
    schema: &'a serde_json::Value,
    schema_name: &'a str,
    cache_key: &'a str,
    cfg: &AzureConfig,
) -> ChatRequest<'a> {
    let messages = vec![
        Message {
            role: deployment.kind.system_role(),
            content: system,
        },
        Message {
            role: "user",
            content: user,
        },
    ];
    let response_format = ResponseFormat {
        kind: "json_schema",
        json_schema: JsonSchemaSpec {
            name: schema_name,
            strict: true,
            schema,
        },
    };
    match deployment.kind {
        ModelKind::Reasoning => ChatRequest {
            model: &deployment.name,
            messages,
            response_format,
            reasoning_effort: Some(deployment.effort_str()),
            max_completion_tokens: Some(cfg.max_completion_tokens),
            prompt_cache_key: Some(cache_key),
            temperature: None,
            seed: None,
            max_tokens: None,
        },
        ModelKind::Golden => ChatRequest {
            model: &deployment.name,
            messages,
            response_format,
            reasoning_effort: None,
            max_completion_tokens: None,
            prompt_cache_key: Some(cache_key),
            temperature: Some(0.0),
            seed: Some(cfg.seed),
            max_tokens: Some(cfg.max_tokens),
        },
    }
}
