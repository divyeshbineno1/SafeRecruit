//! Search-specific id/name newtypes (pure). `CanonicalPersonId` is a P1 `PersonId` that P2 has
//! ALREADY resolved to its canonical representative (lowest-UUIDv7 in the `same_as` component) — it is
//! a *resolved* id, not a new id space. `DisplayName` wraps the golden name projection; because P1's
//! `Person.display_name` is `Option`, `SearchHit.display` is `Option<DisplayName>` (a nameless person
//! still surfaces by facet/id). NEW in P5.

use crate::ids::PersonId;

/// A canonical-resolved person id. `Ord` on the underlying UUIDv7 so it is a stable `BTreeMap` key
/// and the RRF tie-break ("lowest canonical id first") is total + deterministic.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct CanonicalPersonId(pub PersonId);

impl CanonicalPersonId {
    /// The underlying (already-canonical) person id.
    #[must_use]
    pub fn person_id(&self) -> PersonId {
        self.0
    }

    /// The raw UUID.
    #[must_use]
    pub fn as_uuid(&self) -> uuid::Uuid {
        self.0.0
    }
}

/// A person's golden display name.
#[derive(
    Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct DisplayName(pub String);

impl DisplayName {
    /// Borrow the name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
