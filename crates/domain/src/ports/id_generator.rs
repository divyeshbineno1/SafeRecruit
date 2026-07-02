//! The id-minting seam.

/// A source of fresh ids. Domain code MUST call this, never `Uuid::new_v4()`/`Uuid::now_v7()`,
/// so id generation is deterministic under a seeded fake.
pub trait IdGenerator: Send + Sync {
    /// A fresh, time-sortable UUIDv7 (version nibble == 7).
    fn next_id(&self) -> uuid::Uuid;
}
