//! Deterministic fakes for the three domain seams.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// A clock frozen at a fixed instant, advanceable by tests.
pub struct TestClock {
    at: Mutex<time::OffsetDateTime>,
}

impl TestClock {
    /// A clock pinned at `t` until [`advance`](Self::advance) is called.
    #[must_use]
    pub fn fixed(t: time::OffsetDateTime) -> Self {
        Self { at: Mutex::new(t) }
    }

    /// Move the clock forward by `d`.
    pub fn advance(&self, d: time::Duration) {
        let mut g = self.at.lock().expect("clock mutex poisoned");
        *g += d;
    }
}

impl domain::Clock for TestClock {
    fn now(&self) -> time::OffsetDateTime {
        *self.at.lock().expect("clock mutex poisoned")
    }
}

/// A deterministic, sortable UUIDv7 generator: a fixed 48-bit timestamp plus a monotonic counter
/// in the `rand_b` field. Version (7) and variant (RFC4122) nibbles are set, so it passes the same
/// `id_generator_contract` as the real `now_v7()` generator while being fully reproducible.
pub struct SeqIdGenerator {
    base_ms: u64,
    counter: AtomicU64,
}

impl SeqIdGenerator {
    /// Start at a fixed millisecond timestamp and counter value.
    #[must_use]
    pub fn starting_at(base_ms: u64, counter_start: u64) -> Self {
        Self {
            base_ms,
            counter: AtomicU64::new(counter_start),
        }
    }
}

impl domain::IdGenerator for SeqIdGenerator {
    fn next_id(&self) -> uuid::Uuid {
        let c = self.counter.fetch_add(1, Ordering::Relaxed);
        // Layout (big-endian 128-bit): [48-bit ts][4-bit ver=0x7][12-bit rand_a=0]
        //                              [2-bit variant=0b10][62-bit rand_b=counter]
        // All fields above rand_b are fixed, so the value is strictly increasing in `counter`.
        let time48 = u128::from(self.base_ms) & 0xFFFF_FFFF_FFFF;
        let rand_b = u128::from(c) & ((1u128 << 62) - 1);
        let val = (time48 << 80) | (0x7u128 << 76) | (0b10u128 << 62) | rand_b;
        uuid::Uuid::from_u128(val)
    }
}

/// A reproducible RNG. Wraps the SHARED `application::platform` ChaCha8 core so the fake and the
/// real impl produce byte-identical streams for the same seed (no drift surface).
pub struct SeededRng(application::platform::SeededRng);

impl SeededRng {
    /// Seed from a `u64` (canonical expansion shared with the platform impl).
    #[must_use]
    pub fn seeded(seed: u64) -> Self {
        Self(application::platform::SeededRng::from_u64_seed(seed))
    }
}

impl domain::Rng for SeededRng {
    fn next_u64(&self) -> u64 {
        self.0.next_u64()
    }

    fn gen_range(&self, low: u64, high_exclusive: u64) -> u64 {
        self.0.gen_range(low, high_exclusive)
    }
}
