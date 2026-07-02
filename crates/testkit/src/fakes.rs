//! In-memory fakes for application-layer ports, used by the shared contract suites to prove a
//! fake cannot drift from the real impl.

use application::{
    BootContext, BootGuardError, Decision, PolicyGate, RailSettings, RailState, RecordingSeams,
    RedactionMode,
};
use domain::PolicyProfile;

/// A minimal, INDEPENDENT `PolicyGate`. It does NOT delegate to `ProfileGate` (it constructs its
/// own rails), so passing `policy_gate_contract` proves the two impls agree on the invariants.
pub struct FakePolicyGate {
    profile: PolicyProfile,
    rails: RailSettings,
    recording: RecordingSeams,
}

impl FakePolicyGate {
    /// Build a fake gate for a profile.
    #[must_use]
    pub fn for_profile(profile: PolicyProfile) -> Self {
        let mut rails = RailSettings::all_off();
        if profile != PolicyProfile::Dev {
            rails.face_match = RailState::HardOff;
        }
        Self {
            profile,
            rails,
            recording: RecordingSeams::ALWAYS_ON,
        }
    }
}

impl PolicyGate for FakePolicyGate {
    fn profile(&self) -> PolicyProfile {
        self.profile
    }

    fn rails(&self) -> &RailSettings {
        &self.rails
    }

    fn recording(&self) -> &RecordingSeams {
        &self.recording
    }

    fn associate_expansion(&self) -> Decision {
        if self.profile == PolicyProfile::Dev {
            Decision::Allow
        } else {
            Decision::Block
        }
    }

    fn face_match_allowed(&self) -> bool {
        self.profile == PolicyProfile::Dev
    }

    fn redaction_mode(&self) -> RedactionMode {
        if self.profile == PolicyProfile::Dev {
            RedactionMode::Passthrough
        } else {
            RedactionMode::Enforce
        }
    }

    fn requires_consent(&self) -> bool {
        self.profile != PolicyProfile::Dev
    }

    fn boot_guard(&self, ctx: &BootContext) -> Result<(), BootGuardError> {
        application::policy::boot_guard::evaluate(self.profile, ctx)
    }
}
