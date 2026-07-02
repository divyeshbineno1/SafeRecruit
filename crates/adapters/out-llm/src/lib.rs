//! Outbound LLM adapter (P4) — `AzureFoundryEnricher` implementing `application::LLMEnricher` over
//! Azure AI Foundry (Foundry Chat Completions, strict Structured Outputs, Entra bearer auth). Owns
//! the reasoning-safe request (never temperature/top_p/seed/max_tokens for reasoning models), the
//! schemars->strict-schema post-processor + committed schema hashes, o200k_base chunking, jsonschema
//! re-validation, `backon` retry + a `tokio::Semaphore` egress bound, and the ACL that keeps DTO /
//! reqwest / serde_json types from leaking inward. Runs fully offline via cassettes (wiremock); the
//! only remote dependency is `RECORD=1` cassette refresh against the real endpoint.
//!
//! `EntraTokenCache` + the pooled client + config are exported for P5's `AzureEmbedder` to reuse.

mod acl;
mod dtos;
mod hash;
mod request;
mod wire;

pub mod auth;
pub mod chunker;
pub mod config;
pub mod credential;
pub mod embedder;
pub mod enricher;
pub mod prompt;
pub mod strict_schema;

pub use auth::EntraTokenCache;
pub use chunker::{SingleChunker, TiktokenChunker};
pub use config::{AzureConfig, ModelDeployment, ModelKind};
pub use credential::{AuthError, BearerToken, CredentialProvider, StaticCredentialProvider};
pub use embedder::{AzureEmbedder, EmbedderConfig};
pub use enricher::AzureFoundryEnricher;
pub use prompt::Prompt;
pub use strict_schema::{StrictSchema, StrictSchemaError, strict_schema_for, to_strict_schema};

#[cfg(feature = "live")]
pub use credential::EntraCredential;
