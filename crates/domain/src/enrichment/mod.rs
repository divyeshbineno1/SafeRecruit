//! P4 LLM-extraction domain: pure, sync value objects + functions for the span-grounded,
//! drift-provenanced projection over P3's immutable `full_text`. No I/O, no async — the async
//! `LLMEnricher`/`EnrichmentStage` ports live in `crates/application`, exactly like P3's connectors.
//! REUSES P1's `SourceSpan`/`Polarity`/`Confidence`/`Field`/`Relation`/`Platform` and P3's
//! `Sha256Digest`/`Lang` — this module declares NO second span/polarity/reason type.

pub mod coverage;
pub mod drift;
pub mod output;
pub mod span;

pub use coverage::{Coverage, Residual, compute_coverage, losslessness_gap, residual_complement};
pub use drift::{
    DriftProvenance, EnrichmentStop, PromptId, ReasoningEffort, SchemaVersion, UnavailableCause,
    Verbosity, to_datum_unavailable,
};
pub use output::{
    CritiqueVerdict, DedupKey, EntityKind, ExtractedEntity, LocalId, PassAOutput, PassBOutput,
    RawDatum, RawEdge, SpanRef, SubjectKey, dedup_key, subject_key,
};
pub use span::{FuzzyTolerance, SpanVerdict, rebase_span, verify_span};
