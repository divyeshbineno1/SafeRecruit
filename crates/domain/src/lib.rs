#![forbid(unsafe_code)]
//! SafeRecruit pure domain.
//!
//! This crate is the innermost hexagon: value objects, sync ports, and pure services (scan
//! frontier + identity resolution). It does **no I/O**, depends on nothing outward, and carries
//! only the six-crate allowlist (`serde, thiserror, uuid, time, indexmap, rand`). Time, ids, and
//! randomness enter exclusively through the injectable [`Clock`], [`IdGenerator`], and [`Rng`]
//! ports so that "same seams + inputs => byte-identical serialized graph" holds and backs every
//! golden. See `AGENTS.md §3/§6` and `specs/P1-pure-domain.yaml`.

pub mod enrichment;
pub mod error;
pub mod events;
pub mod frontier;
pub mod graph;
pub mod identity;
pub mod ids;
pub mod policy;
pub mod policy_profile;
pub mod ports;
pub mod search;
pub mod survivorship;
pub mod value;

pub use error::DomainError;
pub use graph::{EdgeKey, EdgeRecord, GraphSnapshot, PersonNode, SCHEMA_VERSION};
pub use ids::{
    AssertionId, DatumId, EdgeId, ExtractionRunId, IdentityId, IdentityRef, PersonId, ReportId,
    ScanId, SourceId, TenantId,
};
pub use policy_profile::{PolicyProfile, PolicyProfileId};
pub use ports::{Clock, IdGenerator, Rng};

// Scan frontier + terminal states (relocated here from the P0 `scan` seed).
pub use frontier::{
    Depth, FrontierItem, FrontierStep, Neighbor, ScanBudget, ScanConfig, ScanFrontier, ScanOutcome,
    StoppedReason,
};

// P6 scan-lifecycle event value objects (pure wire contract for SSE / CLI recorder / tests).
pub use events::{NeighborRef, ScanEvent, ScanStopReason};

// Expansion policy (associate-gate) port.
pub use policy::{ExpansionDecision, ExpansionMode, ExpansionPolicy, StaticExpansionPolicy};

// Identity resolution.
pub use identity::merge::{DecidingFeatures, SameAs, canonicalize, unmerge};
pub use identity::routing::{MergeRouting, MergeThresholds, route};
pub use identity::scorer::{
    FellegiSunterScorer, IdentityFeatures, IdentityScore, IdentityScorer, MatchWeights,
};

// Survivorship.
pub use survivorship::{golden, rank};

// Value objects.
pub use value::confidence::Confidence;
pub use value::datum::{
    Datum, DatumValue, Field, Polarity, SubjectRef, UnavailableReason, ValidInterval,
};
pub use value::edge::{Edge, Relation};
pub use value::identity::{Handle, Identity, Platform};
pub use value::person::Person;
pub use value::provenance::{
    CaptureMethod, Extractor, ExtractorVersion, Provenance, SourceAuthority, SourceUrl, Timestamp,
};
pub use value::span::SourceSpan;

// P3 acquisition value objects (pure & sync).
pub use value::acquisition::{
    FetchOutcome, FetchTarget, IdentityCandidate, SearchOutcome, SearchQuery, SourceKind,
};
pub use value::dork::{DorkSpec, DorkTerm};
pub use value::fetch_context::FetchContext;
pub use value::full_text::{FullText, Lang};
pub use value::person_name::{Hints, PersonName};
pub use value::politeness::{PolitenessDecision, RateMode, RobotsMode};
pub use value::raw_capture::{RawBlob, RawCapture, RawMeta, RawRef};
pub use value::sha256::Sha256Digest;
pub use value::unavailable::{FetchUnavailableReason, Unavailable};

// P4 LLM-extraction domain (pure & sync).
pub use enrichment::{
    Coverage, CritiqueVerdict, DedupKey, DriftProvenance, EnrichmentStop, EntityKind,
    ExtractedEntity, FuzzyTolerance, LocalId, PassAOutput, PassBOutput, PromptId, RawDatum,
    RawEdge, ReasoningEffort, Residual, SchemaVersion, SpanRef, SpanVerdict, SubjectKey,
    UnavailableCause, Verbosity, compute_coverage, dedup_key, losslessness_gap, rebase_span,
    residual_complement, subject_key, to_datum_unavailable, verify_span,
};

// P5 search domain (pure & sync). NB: the P5 `search::SearchQuery` is NOT re-exported here — it would
// clash with P3's `value::acquisition::SearchQuery` (the SearXNG discovery query, a different
// concept); reference it as `domain::search::SearchQuery`.
pub use search::{
    CanonicalPersonId, DegradedReason, Dimension, DisplayName, EfSearch, EmbedderVersion,
    Embedding, EmbeddingModel, FacetFilter, FacetKind, FacetValue, FusedHit, Limit, OrderedScore,
    QueryText, RankSignal, RankedItem, RankedList, RrfK, SearchHit, SearchMode, SearchResults,
    normalize_facet, rrf_fuse,
};
