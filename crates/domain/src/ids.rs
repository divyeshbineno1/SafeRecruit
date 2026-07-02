//! Strongly-typed id newtypes. All UUID-backed ids are `Ord` on the raw (time-sortable UUIDv7)
//! value so they are valid `BTreeMap`/`BTreeSet` keys — deterministic iteration order is a hard
//! requirement for byte-stable snapshots (`std::HashMap` is banned in any serialized/iterated type).
//! `PersonId`/`TenantId`/`ScanId` were seeded in P0; P1 ADDS `IdentityId`/`EdgeId`/`DatumId`/
//! `AssertionId` (UUIDv7) and `SourceId` (a stable string key). Ids are minted only via the P0
//! `IdGenerator` port, never `Uuid::new_v4()`.

/// A macro to declare a UUIDv7-backed id newtype with the standard derives.
macro_rules! uuid_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(
            Clone,
            Copy,
            PartialEq,
            Eq,
            PartialOrd,
            Ord,
            Hash,
            Debug,
            serde::Serialize,
            serde::Deserialize,
        )]
        pub struct $name(pub uuid::Uuid);

        impl $name {
            /// The raw UUID.
            #[must_use]
            pub fn as_uuid(&self) -> uuid::Uuid {
                self.0
            }
        }
    };
}

uuid_id!(
    /// Identifies a canonical person node in the graph.
    PersonId
);
uuid_id!(
    /// Identifies a tenant (workspace owner). Every future query is tenant-scoped.
    TenantId
);
uuid_id!(
    /// Identifies a single scan session/workspace.
    ScanId
);
uuid_id!(
    /// Identifies a platform account (an `Identity`) distinct from the canonical `Person`.
    IdentityId
);
uuid_id!(
    /// Identifies a graph edge.
    EdgeId
);
uuid_id!(
    /// Identifies a single datum (a `(subject, field)` claim with provenance).
    DatumId
);
uuid_id!(
    /// Identifies a `same_as` merge assertion (so a merge can be reversed by id).
    AssertionId
);
uuid_id!(
    /// Identifies a single LLM extraction run — a versioned, re-runnable projection over immutable
    /// raw, keyed by content+prompt+schema+model hashes. NEW in P4.
    ExtractionRunId
);
uuid_id!(
    /// Identifies a persisted rendered report version (one per materialized person per scan). Backs
    /// the `ReportReady` event + the green ring (`ReportRepo::exists`). NEW in P6.
    ReportId
);

/// A stable source key such as `"public_web"`, `"linkedin"`. Not a UUID — a human-stable string
/// interned at capture; `Ord` for deterministic iteration.
#[derive(
    Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct SourceId(String);

impl SourceId {
    /// Construct a source id, rejecting an empty key.
    pub fn new(key: impl Into<String>) -> Result<Self, crate::error::DomainError> {
        let key = key.into();
        if key.trim().is_empty() {
            return Err(crate::error::DomainError::EmptySource);
        }
        Ok(Self(key))
    }

    /// The underlying key.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// An opaque, platform-specific reference to an identity to capture (e.g. a profile URL or handle),
/// carried as optional context on a `FetchTarget`. A stable string, `Ord` for determinism. NEW in
/// P3 (P1 defined `IdentityId` for a resolved node; this is the pre-resolution discovery handle).
#[derive(
    Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct IdentityRef(String);

impl IdentityRef {
    /// Construct, rejecting an empty reference.
    pub fn new(r: impl Into<String>) -> Result<Self, crate::error::DomainError> {
        let r = r.into();
        if r.trim().is_empty() {
            return Err(crate::error::DomainError::EmptySource);
        }
        Ok(Self(r))
    }

    /// The underlying reference.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
