//! Every seam contract runs against BOTH the fake and the real impl, so fakes cannot drift.

use std::sync::Arc;

use application::ProfileGate;
use application::platform::{SeededRng as RealRng, SystemClock, UuidV7IdGenerator};
use domain::{Clock, IdGenerator, Rng};
use proptest::prelude::*;
use testkit::contract;
use testkit::{SeededRng, SeqIdGenerator, TestClock};
use time::macros::datetime;

#[test]
fn clock_contract_fake_and_real() {
    contract::clock_contract(|| Arc::new(TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC))));
    contract::clock_contract(|| Arc::new(SystemClock));
}

#[test]
fn id_generator_contract_fake_and_real() {
    contract::id_generator_contract(|| Arc::new(SeqIdGenerator::starting_at(1_577_836_800_000, 0)));
    contract::id_generator_contract(|| Arc::new(UuidV7IdGenerator));
}

#[test]
fn rng_contract_fake_and_real() {
    contract::rng_contract_seeded(|s| Arc::new(SeededRng::seeded(s)));
    contract::rng_contract_seeded(|s| Arc::new(RealRng::from_u64_seed(s)));
}

#[test]
fn policy_gate_contract_fake_and_real() {
    contract::policy_gate_contract(|p| Arc::new(testkit::FakePolicyGate::for_profile(p)));
    contract::policy_gate_contract(|p| Arc::new(ProfileGate::from_profile(p)));
}

#[test]
fn testclock_fixed_and_advance() {
    let c = TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC));
    let a = c.now();
    assert_eq!(c.now(), a, "fixed clock is stable until advanced");
    c.advance(time::Duration::seconds(5));
    assert_eq!(c.now(), a + time::Duration::seconds(5));
}

#[test]
fn seqid_unique_sortable() {
    let g = SeqIdGenerator::starting_at(1_577_836_800_000, 0);
    let ids: Vec<uuid::Uuid> = (0..1000).map(|_| g.next_id()).collect();
    for w in ids.windows(2) {
        assert!(w[0] < w[1], "sequential ids must be strictly increasing");
    }
    let unique: std::collections::BTreeSet<_> = ids.iter().collect();
    assert_eq!(unique.len(), ids.len(), "ids must be unique");
    for id in &ids {
        assert_eq!(id.get_version_num(), 7);
    }
}

proptest! {
    /// Same seed => identical `next_u64` stream of length N.
    #[test]
    fn prop_rng_seed_reproducible(seed in any::<u64>(), n in 1usize..256) {
        let a = SeededRng::seeded(seed);
        let b = SeededRng::seeded(seed);
        let sa: Vec<u64> = (0..n).map(|_| a.next_u64()).collect();
        let sb: Vec<u64> = (0..n).map(|_| b.next_u64()).collect();
        prop_assert_eq!(sa, sb);
    }
}
