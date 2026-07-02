#![forbid(unsafe_code)]
//! SafeRecruit pure domain.
//!
//! This crate is the innermost hexagon: value objects, sync ports, and pure services. It does
//! **no I/O**, depends on nothing outward, and carries only the six-crate allowlist
//! (`serde, thiserror, uuid, time, indexmap, rand`). Time, ids, and randomness enter exclusively
//! through the injectable [`Clock`], [`IdGenerator`], and [`Rng`] ports so that
//! "same seams + inputs => byte-identical serialized graph" is achievable and backs every future
//! golden. See `AGENTS.md §3/§6` and `specs/P0-workspace-skeleton.yaml`.

pub mod error;
pub mod graph;
pub mod ids;
pub mod policy_profile;
pub mod ports;
pub mod scan;
pub mod value;

pub use error::DomainError;
pub use graph::{EdgeKey, EdgeRecord, GraphSnapshot, PersonNode, SCHEMA_VERSION};
pub use ids::{PersonId, ScanId, TenantId};
pub use policy_profile::{PolicyProfile, PolicyProfileId};
pub use ports::{Clock, IdGenerator, Rng};
pub use scan::{ScanOutcome, StoppedReason};
pub use value::span::SourceSpan;
