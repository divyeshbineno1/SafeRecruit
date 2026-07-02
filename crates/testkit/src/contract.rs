//! Shared port-contract suites. Each is a generic function run against BOTH the fake and the real
//! impl, so a fake can never drift from the behaviour the real adapter guarantees.

use std::collections::BTreeSet;
use std::sync::Arc;

use domain::{Clock, IdGenerator, PolicyProfile, Rng};

use application::{
    BootContext, DataClassification, DatastoreDescriptor, Decision, PolicyGate, RedactionMode,
};

/// A `Clock` must be non-decreasing across two reads (holds for both a frozen fake and the real
/// wall clock).
pub fn clock_contract(make: impl Fn() -> Arc<dyn Clock>) {
    let c = make();
    let a = c.now();
    let b = c.now();
    assert!(b >= a, "clock now() must be non-decreasing");
}

/// An `IdGenerator` must mint unique, version-7 UUIDs.
pub fn id_generator_contract(make: impl Fn() -> Arc<dyn IdGenerator>) {
    let g = make();
    let mut seen = BTreeSet::new();
    for _ in 0..1000 {
        let id = g.next_id();
        assert_eq!(id.get_version_num(), 7, "id must be a UUIDv7");
        assert!(seen.insert(id), "ids must be unique");
    }
}

/// A seeded `Rng` must be reproducible (same seed => same stream), diverge on a different seed, and
/// keep `gen_range` within bounds.
pub fn rng_contract_seeded(make_with_seed: impl Fn(u64) -> Arc<dyn Rng>) {
    let a = make_with_seed(42);
    let b = make_with_seed(42);
    let sa: Vec<u64> = (0..64).map(|_| a.next_u64()).collect();
    let sb: Vec<u64> = (0..64).map(|_| b.next_u64()).collect();
    assert_eq!(sa, sb, "same seed => identical stream");

    let c = make_with_seed(43);
    let sc: Vec<u64> = (0..64).map(|_| c.next_u64()).collect();
    assert_ne!(sa, sc, "different seed => different stream");

    let r = make_with_seed(7);
    for _ in 0..1000 {
        let v = r.gen_range(10, 20);
        assert!((10..20).contains(&v), "gen_range out of bounds: {v}");
    }
}

/// A `PolicyGate` must, for every profile: keep recording seams always-on, report the requested
/// profile, hard-off face-match outside dev, gate associate-expansion / redaction / consent by
/// profile, and run a profile-specific boot guard (dev refuses remote, compliant/prod accept). The
/// same guarantees a fake gate must uphold — running both through this proves the fake can't drift.
pub fn policy_gate_contract(make: impl Fn(PolicyProfile) -> Arc<dyn PolicyGate>) {
    let remote =
        DatastoreDescriptor::parse("postgres://u:p@db.remote.example:5432/db").expect("valid url");
    for p in [
        PolicyProfile::Dev,
        PolicyProfile::Compliant,
        PolicyProfile::Prod,
    ] {
        let g = make(p);
        let is_dev = p == PolicyProfile::Dev;

        assert!(g.recording().all_on(), "recording seams must be always-on");
        assert_eq!(g.profile(), p, "gate must report the requested profile");
        assert_eq!(
            g.face_match_allowed(),
            is_dev,
            "face-match allowed only in dev"
        );
        assert_eq!(
            g.associate_expansion(),
            if is_dev {
                Decision::Allow
            } else {
                Decision::Block
            },
            "associate expansion gated outside dev"
        );
        assert_eq!(
            g.redaction_mode(),
            if is_dev {
                RedactionMode::Passthrough
            } else {
                RedactionMode::Enforce
            },
            "redaction enforced outside dev"
        );
        assert_eq!(
            g.requires_consent(),
            !is_dev,
            "consent required outside dev"
        );

        // Boot guard is profile-specific: only dev refuses a remote datastore.
        let ctx = BootContext {
            profile: p,
            datastore: Some(remote.clone()),
            data_classification: DataClassification::Synthetic,
            allow_real_data: false,
        };
        assert_eq!(
            g.boot_guard(&ctx).is_err(),
            is_dev,
            "only dev refuses a remote datastore at boot"
        );
    }
}
