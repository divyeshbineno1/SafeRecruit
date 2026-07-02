//! PolicyGate behaviour per profile, parameterised over both profiles from day one.

use application::{Decision, PolicyGate, ProfileGate, RailState, RedactionMode};
use domain::PolicyProfile;
use proptest::prelude::*;
use rstest::rstest;

#[test]
fn dev_all_rails_off() {
    let g = ProfileGate::dev();
    let r = g.rails();
    assert_eq!(r.associate_expansion, RailState::Off);
    assert_eq!(r.protected_class_redaction, RailState::Off);
    assert_eq!(r.jurisdiction_gating, RailState::Off);
    assert_eq!(r.consent_required, RailState::Off);
    assert_eq!(r.face_match, RailState::Off);
    assert_eq!(g.associate_expansion(), Decision::Allow);
    assert_eq!(g.redaction_mode(), RedactionMode::Passthrough);
    assert!(g.face_match_allowed());
    assert!(!g.requires_consent());
}

#[test]
fn compliant_all_rails_on() {
    let g = ProfileGate::compliant();
    let r = g.rails();
    assert_eq!(r.associate_expansion, RailState::On);
    assert_eq!(r.protected_class_redaction, RailState::On);
    assert_eq!(r.face_match, RailState::HardOff);
    assert_eq!(g.associate_expansion(), Decision::Block);
    assert_eq!(g.redaction_mode(), RedactionMode::Enforce);
    assert!(!g.face_match_allowed());
    assert!(g.requires_consent());
}

#[test]
fn prod_face_match_hard_off() {
    let g = ProfileGate::prod();
    assert_eq!(g.rails().face_match, RailState::HardOff);
    assert!(!g.face_match_allowed());
    assert_eq!(g.associate_expansion(), Decision::Block);
}

#[rstest]
#[case(PolicyProfile::Dev)]
#[case(PolicyProfile::Compliant)]
#[case(PolicyProfile::Prod)]
fn recording_seams_always_on(#[case] p: PolicyProfile) {
    let g = ProfileGate::from_profile(p);
    assert!(
        g.recording().all_on(),
        "recording seams must be always-on under {p:?}"
    );
}

#[rstest]
#[case(PolicyProfile::Dev, Decision::Allow, RedactionMode::Passthrough, true)]
#[case(
    PolicyProfile::Compliant,
    Decision::Block,
    RedactionMode::Enforce,
    false
)]
fn dual_profile_decisions(
    #[case] p: PolicyProfile,
    #[case] expansion: Decision,
    #[case] redaction: RedactionMode,
    #[case] face_match: bool,
) {
    let g = ProfileGate::from_profile(p);
    assert_eq!(g.associate_expansion(), expansion);
    assert_eq!(g.redaction_mode(), redaction);
    assert_eq!(g.face_match_allowed(), face_match);
}

proptest! {
    /// For ANY profile, recording seams are all-on.
    #[test]
    fn prop_recording_seams_invariant(which in 0u8..3) {
        let p = match which {
            0 => PolicyProfile::Dev,
            1 => PolicyProfile::Compliant,
            _ => PolicyProfile::Prod,
        };
        prop_assert!(ProfileGate::from_profile(p).recording().all_on());
    }
}
