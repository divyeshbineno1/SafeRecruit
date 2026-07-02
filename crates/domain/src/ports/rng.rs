//! The randomness seam.

/// A source of randomness with interior mutability. Consume it in a single-threaded,
/// deterministic order within a scan so a seeded implementation reproduces byte-identically.
/// Domain code MUST call this, never `rand::rng()`/thread entropy.
pub trait Rng: Send + Sync {
    /// The next 64-bit draw from the stream.
    fn next_u64(&self) -> u64;

    /// A uniform draw in `[low, high_exclusive)` via rejection sampling (no modulo bias).
    ///
    /// Panics only on an empty/inverted range (`high_exclusive <= low`) — documented, and never
    /// reachable from untrusted input in the domain.
    fn gen_range(&self, low: u64, high_exclusive: u64) -> u64;
}
