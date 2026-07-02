//! Determinism harness: same seams => byte-identical serialized empty graph.

use domain::GraphSnapshot;
use proptest::prelude::*;
use testkit::{SeqIdGenerator, TestClock, canonical_json};
use time::OffsetDateTime;
use time::macros::datetime;

#[test]
fn empty_graph_is_byte_identical_under_fixed_seams() {
    let build = || {
        let clock = TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC));
        let ids = SeqIdGenerator::starting_at(1_577_836_800_000, 0);
        canonical_json(&GraphSnapshot::empty(&clock, &ids))
    };
    assert_eq!(build(), build());
}

proptest! {
    /// For any fixed (base_ms, counter), two independently built empty snapshots serialize
    /// byte-identically.
    #[test]
    fn prop_determinism_empty_graph(
        base_ms in 1_500_000_000_000u64..1_800_000_000_000u64,
        counter in 0u64..10_000u64,
    ) {
        let build = || {
            let nanos = i128::from(base_ms) * 1_000_000;
            let clock = TestClock::fixed(OffsetDateTime::from_unix_timestamp_nanos(nanos).unwrap());
            let ids = SeqIdGenerator::starting_at(base_ms, counter);
            canonical_json(&GraphSnapshot::empty(&clock, &ids))
        };
        prop_assert_eq!(build(), build());
    }

    /// Serializing the same value twice yields identical bytes (guards against an accidental
    /// `std::HashMap` in a serialized type).
    #[test]
    fn prop_canonical_serialization_stable(
        base_ms in 1_500_000_000_000u64..1_800_000_000_000u64,
    ) {
        let nanos = i128::from(base_ms) * 1_000_000;
        let clock = TestClock::fixed(OffsetDateTime::from_unix_timestamp_nanos(nanos).unwrap());
        let ids = SeqIdGenerator::starting_at(base_ms, 0);
        let snap = GraphSnapshot::empty(&clock, &ids);
        prop_assert_eq!(canonical_json(&snap), canonical_json(&snap));
    }
}
