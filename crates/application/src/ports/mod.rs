//! Async DRIVEN ports (repositories, connectors, ...). These live in the application layer (via
//! `async-trait`), NEVER in the pure domain — so the domain dep allowlist stays the six sync crates
//! and `cargo xtask check-deps` fails on any `async-trait`-in-domain edge. P2 defines the first two:
//! `PersonGraphRepo` and `AccessLog`.

pub mod access_log;
pub mod person_graph;

pub use access_log::{AccessAction, AccessEntry, AccessFilter, AccessLog};
pub use person_graph::{
    Assertion, GoldenDatum, NeighborNode, Neighborhood, PersonGraphRepo, Predicate,
};
