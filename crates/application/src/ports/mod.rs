//! Async DRIVEN ports (repositories, connectors, ...). These live in the application layer (via
//! `async-trait`), NEVER in the pure domain — so the domain dep allowlist stays the six sync crates
//! and `cargo xtask check-deps` fails on any `async-trait`-in-domain edge. P2 defines the first two:
//! `PersonGraphRepo` and `AccessLog`.

pub mod access_log;
pub mod person_graph;

// P3 acquisition ports (SourceConnector Strategy + RawStore) + their typed errors.
pub mod acquisition_errors;
pub mod raw_store;
pub mod source_connector;

// P4 LLM extraction port (the fakeable Azure boundary).
pub mod llm;

pub use access_log::{AccessAction, AccessEntry, AccessFilter, AccessLog};
pub use person_graph::{
    Assertion, GoldenDatum, NeighborNode, Neighborhood, PersonGraphRepo, Predicate,
};

pub use acquisition_errors::{AcquisitionError, RawStoreError};
pub use llm::{ChunkContext, EnricherError, LLMEnricher};
pub use raw_store::RawStore;
pub use source_connector::SourceConnector;
