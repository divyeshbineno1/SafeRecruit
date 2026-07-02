//! Rail/gate config value objects. The `PolicyProfile` enum itself lives in the DOMAIN and is
//! imported here — application never redeclares it.

/// The state of a single enforcement rail.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RailState {
    /// Restriction inactive, but flippable on later.
    Off,
    /// Restriction active.
    On,
    /// Restriction permanently unavailable — cannot be flipped on (e.g. face-match under
    /// BIPA / IL-TX-WA). Distinct from `Off` on purpose.
    HardOff,
}

/// A policy decision at a choke point.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Decision {
    /// Proceed.
    Allow,
    /// Block.
    Block,
}

/// How the redaction hook behaves.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RedactionMode {
    /// No-op pass-through (recording seam only).
    Passthrough,
    /// Actively filter protected-class data.
    Enforce,
}

/// The full set of enforcement rails, one `RailState` each. Flips by profile only, never by code
/// branch. `#[serde(...)]`-friendly so the per-profile golden snapshots capture it exactly.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct RailSettings {
    /// Recursive associate-graph expansion (the single highest legal-risk rail).
    pub associate_expansion: RailState,
    /// Protected-class (EEOC) redaction.
    pub protected_class_redaction: RailState,
    /// Jurisdiction gating (FCRA/GDPR/DPDP routing).
    pub jurisdiction_gating: RailState,
    /// Consent capture requirement.
    pub consent_required: RailState,
    /// Adverse-action gate.
    pub adverse_action_gate: RailState,
    /// §605 obsolescence filter.
    pub obsolescence_filter: RailState,
    /// Off-duty-conduct suppression.
    pub off_duty_suppression: RailState,
    /// Face-match (`HardOff` under compliant/prod).
    pub face_match: RailState,
}

impl RailSettings {
    /// Dev: every rail OFF, face-match OFF (flippable, but off) — full unrestricted capability.
    #[must_use]
    pub const fn all_off() -> Self {
        Self {
            associate_expansion: RailState::Off,
            protected_class_redaction: RailState::Off,
            jurisdiction_gating: RailState::Off,
            consent_required: RailState::Off,
            adverse_action_gate: RailState::Off,
            obsolescence_filter: RailState::Off,
            off_duty_suppression: RailState::Off,
            face_match: RailState::Off,
        }
    }

    /// Compliant: every rail ON, face-match `HardOff`.
    #[must_use]
    pub const fn all_on() -> Self {
        Self {
            associate_expansion: RailState::On,
            protected_class_redaction: RailState::On,
            jurisdiction_gating: RailState::On,
            consent_required: RailState::On,
            adverse_action_gate: RailState::On,
            obsolescence_filter: RailState::On,
            off_duty_suppression: RailState::On,
            face_match: RailState::HardOff,
        }
    }

    /// Prod: per-tenant flippable defaults. In P0 these mirror `all_on` (safe defaults) until the
    /// jurisdiction engine lands; face-match stays `HardOff`.
    #[must_use]
    pub const fn prod_defaults() -> Self {
        Self::all_on()
    }
}

/// The recording seams. ALWAYS ON in every profile — they only record/route, never restrict.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct RecordingSeams {
    /// Provenance captured on every datum/edge.
    pub provenance: bool,
    /// Confidence captured on every datum/merge.
    pub confidence: bool,
    /// Append-only audit log.
    pub audit_log: bool,
    /// Redaction hook present in the render path (no-op under dev).
    pub redaction_hook_present: bool,
}

impl RecordingSeams {
    /// The one and only legal value — a property test asserts this can never be off.
    pub const ALWAYS_ON: Self = Self {
        provenance: true,
        confidence: true,
        audit_log: true,
        redaction_hook_present: true,
    };

    /// Whether all four seams are on.
    #[must_use]
    pub const fn all_on(&self) -> bool {
        self.provenance && self.confidence && self.audit_log && self.redaction_hook_present
    }
}
