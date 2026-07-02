//! Strongly-typed id newtypes. All are `Ord` so they are valid `BTreeMap` keys — deterministic
//! iteration order is a hard requirement for byte-stable snapshots (`std::HashMap` is banned in
//! any serialized/iterated-for-output type). `TenantId` is present from commit #1 so no future
//! query can be written tenant-blind.

/// Identifies a person node in the graph.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct PersonId(pub uuid::Uuid);

/// Identifies a tenant (workspace owner). Every future query is tenant-scoped.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct TenantId(pub uuid::Uuid);

/// Identifies a single scan session/workspace.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct ScanId(pub uuid::Uuid);
