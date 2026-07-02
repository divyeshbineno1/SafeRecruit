//! Production seam implementations. The composition roots are the ONLY legitimate callers of
//! `now()`/`now_v7()`/entropy, so these live here (in the application) rather than in the pure
//! domain. Reproducible randomness uses `rand_chacha::ChaCha8Rng` (a fixed, portable stream) —
//! NEVER `StdRng`, whose algorithm can change across `rand` releases. This single ChaCha8/v7 core
//! is reused by `testkit` so the fake and the real impl cannot silently drift.

use std::sync::Mutex;

use rand::{RngCore, SeedableRng};
use rand_chacha::ChaCha8Rng;

/// The real wall clock.
pub struct SystemClock;

impl domain::Clock for SystemClock {
    fn now(&self) -> time::OffsetDateTime {
        time::OffsetDateTime::now_utc()
    }
}

/// The real UUIDv7 generator.
pub struct UuidV7IdGenerator;

impl domain::IdGenerator for UuidV7IdGenerator {
    fn next_id(&self) -> uuid::Uuid {
        uuid::Uuid::now_v7()
    }
}

/// Expand a `u64` seed into the 32-byte ChaCha8 seed. Shared by the platform impl and `testkit` so
/// a given `u64` always produces the same stream in both.
#[must_use]
pub fn seed32(seed: u64) -> [u8; 32] {
    let mut s = [0u8; 32];
    s[..8].copy_from_slice(&seed.to_le_bytes());
    s
}

/// A reproducible RNG backed by `ChaCha8Rng` behind a `Mutex` (interior mutability, single
/// deterministic consumption order within a scan).
pub struct SeededRng(Mutex<ChaCha8Rng>);

impl SeededRng {
    /// Construct from an explicit 32-byte seed.
    #[must_use]
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self(Mutex::new(ChaCha8Rng::from_seed(seed)))
    }

    /// Construct from a `u64` seed (via [`seed32`]) — the canonical path shared with `testkit`.
    #[must_use]
    pub fn from_u64_seed(seed: u64) -> Self {
        Self::from_seed(seed32(seed))
    }

    /// Construct from OS entropy (production only; never exercised by deterministic tests).
    #[must_use]
    pub fn from_entropy() -> Self {
        Self(Mutex::new(ChaCha8Rng::from_os_rng()))
    }
}

impl domain::Rng for SeededRng {
    fn next_u64(&self) -> u64 {
        self.0.lock().expect("rng mutex poisoned").next_u64()
    }

    fn gen_range(&self, low: u64, high_exclusive: u64) -> u64 {
        assert!(
            high_exclusive > low,
            "gen_range: empty or inverted range [{low}, {high_exclusive})"
        );
        let span = high_exclusive - low;
        // Largest multiple of `span` that fits in u64 — reject above it to remove modulo bias.
        let limit = u64::MAX - (u64::MAX % span);
        loop {
            let x = self.0.lock().expect("rng mutex poisoned").next_u64();
            if x < limit {
                return low + (x % span);
            }
        }
    }
}
