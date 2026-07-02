//! Versioned system prompts — committed, reviewable files embedded at compile time. Each is hashed
//! (sha256) into the drift provenance + used as the `prompt_cache_key` seed, so a prompt edit changes
//! the hash and auto-triggers re-extraction (never a silent prompt drift).

use domain::{PromptId, Sha256Digest};

use crate::hash::sha256;

/// A loaded, hashed prompt.
#[derive(Clone, Debug)]
pub struct Prompt {
    /// Stable id (e.g. `pass_a.v1`).
    pub id: PromptId,
    /// Content hash.
    pub sha256: Sha256Digest,
    /// The verbatim prompt text.
    pub text: &'static str,
}

impl Prompt {
    fn new(id: &str, text: &'static str) -> Self {
        Self {
            id: PromptId(id.to_string()),
            sha256: sha256(text.as_bytes()),
            text,
        }
    }
}

const PASS_A: &str = include_str!("../prompts/pass_a.v1.md");
const PASS_B: &str = include_str!("../prompts/pass_b.v1.md");
const PASS_C: &str = include_str!("../prompts/pass_c_critic.v1.md");

/// The Pass A (entities + datums + residual + coverage) prompt.
#[must_use]
pub fn pass_a() -> Prompt {
    Prompt::new("pass_a.v1", PASS_A)
}

/// The Pass B (edges) prompt.
#[must_use]
pub fn pass_b() -> Prompt {
    Prompt::new("pass_b.v1", PASS_B)
}

/// The Pass C (critic) prompt.
#[must_use]
pub fn pass_c() -> Prompt {
    Prompt::new("pass_c_critic.v1", PASS_C)
}
