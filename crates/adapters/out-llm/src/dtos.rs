//! Wire DTOs for the LLM structured output — `schemars`-derived (for the strict JSON Schema) and
//! `serde`-deserialized (for parsing the response). FLAT by design: spans are `start`/`end`/`quote`
//! fields (not a nested object) to keep nesting shallow (Azure strict caps depth at 5) and to make
//! the model's job easier. The ACL (`acl.rs`) maps these to the domain `PassAOutput`/`PassBOutput` —
//! 3rd-party/DTO types never leak inward.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Pass A structured output.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PassADto {
    /// Entities surfaced in the chunk.
    pub entities: Vec<EntityDto>,
    /// Datums with byte-offset spans.
    pub datums: Vec<DatumDto>,
    /// Acknowledged-but-unmapped spans.
    pub residual: Vec<SpanDto>,
    /// Self-reported coverage.
    pub coverage: CoverageDto,
}

/// An extracted entity.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EntityDto {
    /// Chunk-local id.
    pub local_id: u32,
    /// Entity kind (`person`/`organization`/`location`/label).
    pub kind: String,
    /// Display name.
    pub display: String,
    /// Platform, if a platform account.
    pub platform: Option<String>,
    /// Handle, if known.
    pub handle: Option<String>,
}

/// A datum with a byte-offset grounding span.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DatumDto {
    /// The subject entity's chunk-local id.
    pub subject_local_id: u32,
    /// The field/attribute.
    pub field: String,
    /// The raw value.
    pub value: String,
    /// A normalized value, if provided.
    pub value_normalized: Option<String>,
    /// Start byte offset in the chunk.
    pub start: u32,
    /// End byte offset in the chunk.
    pub end: u32,
    /// Verbatim quote at `[start, end)`.
    pub quote: String,
    /// Confidence in `[0,1]`.
    pub confidence: f64,
    /// `asserted`/`negated`/`uncertain`.
    pub polarity: String,
}

/// A byte-offset span (used for residual).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SpanDto {
    /// Start byte offset.
    pub start: u32,
    /// End byte offset.
    pub end: u32,
    /// Verbatim quote.
    pub quote: String,
}

/// Self-reported coverage.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CoverageDto {
    /// Non-whitespace bytes total.
    pub chars_total: u32,
    /// Non-whitespace bytes the model mapped.
    pub chars_mapped: u32,
    /// Whether the model believes it mapped everything.
    pub self_reported_complete: bool,
}

/// Pass B structured output.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PassBDto {
    /// Edges among Pass A entities.
    pub edges: Vec<EdgeDto>,
}

/// An extracted edge.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EdgeDto {
    /// Source entity local id.
    pub src_local_id: u32,
    /// Destination entity local id.
    pub dst_local_id: u32,
    /// The relation.
    pub relation: String,
    /// Whether the relation is directed.
    pub directed: bool,
    /// Start byte offset.
    pub start: u32,
    /// End byte offset.
    pub end: u32,
    /// Verbatim quote.
    pub quote: String,
    /// Confidence in `[0,1]`.
    pub confidence: f64,
}

/// Pass C structured output.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PassCDto {
    /// Critic verdicts.
    pub verdicts: Vec<CritiqueDto>,
}

/// A critic verdict on one low-confidence datum.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CritiqueDto {
    /// The datum's subject local id.
    pub subject_local_id: u32,
    /// The datum's field.
    pub field: String,
    /// Whether the claim is upheld.
    pub upheld: bool,
    /// The critic-adjusted confidence.
    pub adjusted_confidence: f64,
}
