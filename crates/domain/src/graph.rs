//! The determinism harness. In P0 the graph is always empty; it exists purely so
//! "same seams => byte-identical serialized empty graph" is provable before any real domain logic.
//! P1 extends the aggregate (named `PersonGraph` downstream); P6 projects it to the wire
//! `GraphContract`. `schema_version` IS the shared graph-contract version, bumped whenever that
//! projection changes.

use std::collections::BTreeMap;

use crate::ids::PersonId;
use crate::ports::{Clock, IdGenerator};

/// The shared graph-contract version. Bumped when the wire projection changes.
pub const SCHEMA_VERSION: u16 = 1;

/// A person node. Extended with real fields in P1; empty placeholder in P0.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct PersonNode {}

/// A deterministic edge key (`from -> to` under a relationship `kind`). `Ord` so it is a valid
/// `BTreeMap` key with a stable iteration order.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub struct EdgeKey {
    /// Source person.
    pub from: PersonId,
    /// Target person.
    pub to: PersonId,
    /// Relationship kind (e.g. "tagged", "mentioned").
    pub kind: String,
}

/// An edge record. Extended with provenance/confidence in P1/P2; empty placeholder in P0.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct EdgeRecord {}

/// An immutable, serializable snapshot of the person graph. Serialize-only (never deserialized) —
/// it is a projection artifact, and struct keys in `edges` are not valid JSON object keys.
#[derive(Clone, Debug, serde::Serialize)]
pub struct GraphSnapshot {
    /// The shared contract version ([`SCHEMA_VERSION`]).
    pub schema_version: u16,
    /// When the snapshot was generated — sourced from a [`Clock`], never `now_utc()` directly.
    #[serde(with = "time::serde::rfc3339")]
    pub generated_at: time::OffsetDateTime,
    /// The snapshot id — sourced from an [`IdGenerator`], never `now_v7()` directly.
    pub snapshot_id: uuid::Uuid,
    /// Person nodes, keyed by id (empty in P0). `BTreeMap` => deterministic iteration.
    pub persons: BTreeMap<PersonId, PersonNode>,
    /// Edges, keyed deterministically (empty in P0).
    pub edges: BTreeMap<EdgeKey, EdgeRecord>,
}

impl GraphSnapshot {
    /// Build an empty snapshot. Deterministic under fixed seams: identical `(clock, ids)` produce
    /// a byte-identical serialization.
    #[must_use]
    pub fn empty(clock: &dyn Clock, ids: &dyn IdGenerator) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            generated_at: clock.now(),
            snapshot_id: ids.next_id(),
            persons: BTreeMap::new(),
            edges: BTreeMap::new(),
        }
    }
}
