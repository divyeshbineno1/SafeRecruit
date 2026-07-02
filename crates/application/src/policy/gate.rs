//! The PolicyGate strategy. One trait, one concrete `ProfileGate`; every flow consults it so
//! there is a single testable choke point.

use domain::{Datum, PolicyProfile, PolitenessDecision};

use super::boot_guard::{self, BootContext, BootGuardError};
use super::profile::{Decision, RailSettings, RailState, RecordingSeams, RedactionMode};
use super::redaction::{self, DatumRedaction, TextRedaction};

/// The policy choke point. Recording seams are invariant (always on); enforcement decisions flip
/// by profile only.
pub trait PolicyGate: Send + Sync {
    /// The active profile.
    fn profile(&self) -> PolicyProfile;
    /// The rail settings for this profile.
    fn rails(&self) -> &RailSettings;
    /// The recording seams (invariant: always [`RecordingSeams::ALWAYS_ON`]).
    fn recording(&self) -> &RecordingSeams;
    /// Whether recursive associate expansion is allowed.
    fn associate_expansion(&self) -> Decision;
    /// Whether face-match is permitted (false whenever the rail is `HardOff`).
    fn face_match_allowed(&self) -> bool;
    /// How the redaction hook behaves.
    fn redaction_mode(&self) -> RedactionMode;
    /// Whether consent is required before scanning.
    fn requires_consent(&self) -> bool;
    /// The fail-safe boot guard.
    fn boot_guard(&self, ctx: &BootContext) -> Result<(), BootGuardError>;

    /// Pre-LLM redaction hook (P4): mask protected-class spans in `text` BEFORE any model sees it,
    /// offset-preserving so byte-spans stay valid. A pass-through no-op under `Passthrough` (dev).
    /// The single choke point routes through `redaction_mode()`, so there is no scattered `if`.
    fn pre_llm_redact<'a>(&self, text: &'a str) -> TextRedaction<'a> {
        redaction::pre_llm_redact(self.redaction_mode(), text)
    }

    /// Post-extraction redaction hook (P4): drop protected-class datums AFTER extraction, with a
    /// withholding-log entry per drop. No-op under `Passthrough`; toxicity-as-evidence is kept.
    fn post_extract_redact(&self, datums: Vec<Datum>) -> DatumRedaction {
        redaction::post_extract_redact(self.redaction_mode(), datums)
    }

    /// Resolve the robots/rate posture for a host — the SINGLE politeness choke point (P3). The
    /// `host` is available for future per-host rules; the default keys only off the profile: `dev`
    /// may relax (against fixtures), `compliant`/`prod` are always strict. A relaxation refused
    /// under a strict profile is routed to the withholding log at the call site.
    fn resolve_politeness(&self, _host: &str) -> PolitenessDecision {
        match self.profile() {
            PolicyProfile::Dev => PolitenessDecision::relaxed(),
            PolicyProfile::Compliant | PolicyProfile::Prod => PolitenessDecision::strict(),
        }
    }
}

/// The concrete profile-driven gate. Rail settings are baked at construction.
#[derive(Clone, Copy, Debug)]
pub struct ProfileGate {
    profile: PolicyProfile,
    rails: RailSettings,
    recording: RecordingSeams,
}

impl ProfileGate {
    /// Dev: all rails off, face-match off, recording always on.
    #[must_use]
    pub const fn dev() -> Self {
        Self {
            profile: PolicyProfile::Dev,
            rails: RailSettings::all_off(),
            recording: RecordingSeams::ALWAYS_ON,
        }
    }

    /// Compliant: all rails on, face-match `HardOff`, recording always on.
    #[must_use]
    pub const fn compliant() -> Self {
        Self {
            profile: PolicyProfile::Compliant,
            rails: RailSettings::all_on(),
            recording: RecordingSeams::ALWAYS_ON,
        }
    }

    /// Prod: per-tenant flippable defaults, face-match `HardOff`, recording always on.
    #[must_use]
    pub const fn prod() -> Self {
        Self {
            profile: PolicyProfile::Prod,
            rails: RailSettings::prod_defaults(),
            recording: RecordingSeams::ALWAYS_ON,
        }
    }

    /// Resolve the gate for a profile.
    #[must_use]
    pub const fn from_profile(p: PolicyProfile) -> Self {
        match p {
            PolicyProfile::Dev => Self::dev(),
            PolicyProfile::Compliant => Self::compliant(),
            PolicyProfile::Prod => Self::prod(),
        }
    }
}

impl PolicyGate for ProfileGate {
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
        // Off => no restriction => Allow. On/HardOff => restriction active => Block.
        if self.rails.associate_expansion == RailState::Off {
            Decision::Allow
        } else {
            Decision::Block
        }
    }

    fn face_match_allowed(&self) -> bool {
        self.rails.face_match != RailState::HardOff
    }

    fn redaction_mode(&self) -> RedactionMode {
        if self.rails.protected_class_redaction == RailState::Off {
            RedactionMode::Passthrough
        } else {
            RedactionMode::Enforce
        }
    }

    fn requires_consent(&self) -> bool {
        self.rails.consent_required != RailState::Off
    }

    fn boot_guard(&self, ctx: &BootContext) -> Result<(), BootGuardError> {
        boot_guard::evaluate(self.profile, ctx)
    }
}
