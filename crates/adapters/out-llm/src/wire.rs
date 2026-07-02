//! The hand-built Azure Chat Completions wire structs. We own these (not async-openai) to GUARANTEE
//! the reasoning-safe request: `temperature`/`top_p`/`seed`/`max_tokens` are simply not present as
//! serialized fields for a reasoning call (there is no `top_p` field at all), and `verbosity` is
//! never sent (Azure Chat Completions rejects it — it is recorded in drift only). The response
//! `content` arrives as a JSON STRING that we second-parse; `system_fingerprint` is nullable.

use serde::{Deserialize, Serialize};

/// One chat message.
#[derive(Serialize)]
pub struct Message<'a> {
    /// `developer` (reasoning) / `system` (golden) / `user`.
    pub role: &'a str,
    /// Message content.
    pub content: &'a str,
}

/// `response_format: { type: "json_schema", json_schema: { name, strict, schema } }`.
#[derive(Serialize)]
pub struct ResponseFormat<'a> {
    #[serde(rename = "type")]
    pub kind: &'a str,
    pub json_schema: JsonSchemaSpec<'a>,
}

/// The strict json_schema spec.
#[derive(Serialize)]
pub struct JsonSchemaSpec<'a> {
    pub name: &'a str,
    pub strict: bool,
    pub schema: &'a serde_json::Value,
}

/// The chat-completions request body. Every reasoning-forbidden field is an `Option` skipped when
/// `None` — a reasoning request leaves them all `None`, so they never serialize. There is
/// deliberately NO `top_p` and NO `verbosity` field at all.
#[derive(Serialize)]
pub struct ChatRequest<'a> {
    pub model: &'a str,
    pub messages: Vec<Message<'a>>,
    pub response_format: ResponseFormat<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_completion_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_cache_key: Option<&'a str>,
    // --- golden (non-reasoning) escape-hatch fields; ALWAYS None for reasoning models ---
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
}

/// The chat-completions response envelope (only the fields we consume; serde ignores the rest —
/// `system_fingerprint`/`model`/`usage` are recorded via config-frozen drift, not read from here).
#[derive(Deserialize)]
pub struct ChatResponse {
    #[serde(default)]
    pub choices: Vec<Choice>,
}

/// One choice.
#[derive(Deserialize, Default)]
pub struct Choice {
    /// `stop` / `length` / `content_filter` / `tool_calls`.
    #[serde(default)]
    pub finish_reason: Option<String>,
    #[serde(default)]
    pub message: ChoiceMessage,
}

/// The choice message.
#[derive(Deserialize, Default)]
pub struct ChoiceMessage {
    /// The structured JSON, delivered as a STRING to second-parse.
    #[serde(default)]
    pub content: Option<String>,
    /// A non-null refusal string if the model refused.
    #[serde(default)]
    pub refusal: Option<String>,
}

/// The Azure error envelope (`400`/`429`/`5xx` bodies).
#[derive(Deserialize, Default)]
pub struct ErrorEnvelope {
    #[serde(default)]
    pub error: ApiError,
}

/// The inner error object.
#[derive(Deserialize, Default)]
pub struct ApiError {
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}
