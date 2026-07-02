//! Outbound LLM adapter (P0 stub). Azure AI Foundry lossless structuring (async-openai +
//! azure_identity, strict Structured Outputs, cassette replay) arrives in P4.

/// The phase in which this adapter gains real infra dependencies.
///
/// ```
/// assert_eq!(out_llm::infra_arrives_in(), "P4");
/// ```
#[must_use]
pub fn infra_arrives_in() -> &'static str {
    "P4"
}
