#![forbid(unsafe_code)]
//! SafeRecruit pure domain.
//!
//! This crate is the innermost hexagon: value objects, sync ports, and pure services (scan
//! frontier + identity resolution). It does **no I/O**, depends on nothing outward, and carries
//! only the six-crate allowlist (`serde, thiserror, uuid, time, indexmap, rand`). Time, ids, and
//! randomness enter exclusively through the injectable [`Clock`], [`IdGenerator`], and [`Rng`]
//! ports so that "same seams + inputs => byte-identical serialized graph" holds and backs every
//! golden. See `AGENTS.md §3/§6` and `specs/P1-pure-domain.yaml`.

pub mod error;
pub mod frontier;
pub mod graph;
pub mod identity;
pub mod ids;
pub mod policy;
pub mod policy_profile;
pub mod ports;
pub mod survivorship;
pub mod value;

pub use error::DomainError;
pub use graph::{EdgeKey, EdgeRecord, GraphSnapshot, PersonNode, SCHEMA_VERSION};
pub use ids::{AssertionId, DatumId, EdgeId, IdentityId, PersonId, ScanId, SourceId, TenantId};
pub use policy_profile::{PolicyProfile, PolicyProfileId};
pub use ports::{Clock, IdGenerator, Rng};

// Scan frontier + terminal states (relocated here from the P0 `scan` seed).
pub use frontier::{
    Depth, FrontierItem, FrontierStep, Neighbor, ScanBudget, ScanConfig, ScanFrontier, ScanOutcome,
    StoppedReason,
};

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
