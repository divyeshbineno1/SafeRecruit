//! The policy profile — a PURE, behaviourless value object. It lives in the DOMAIN (not the
//! application) because P1's domain frontier gate and P6's domain `ScanEvent` both reference it,
//! and the domain cannot depend on the application. The application's `PolicyGate`/`ProfileGate`
//! (the actual rail policy) CONSUME this type.

/// Which environment profile the system is running under. Serializes lowercase to match the
/// `POLICY_PROFILE` env var and the SSE wire (`"dev" | "compliant" | "prod"`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PolicyProfile {
    /// All enforcement rails OFF — full unrestricted capability for local dev + tests against
    /// synthetic/fixture data only. Recording seams stay ON. Refuses to boot against prod data.
    Dev,
    /// All enforcement rails ON — proves the rails work (CI/QA).
    Compliant,
    /// Per-tenant flippable via the jurisdiction engine.
    Prod,
}

/// Alias used by P1 (which refers to the profile as `PolicyProfileId`). Single source of truth —
/// no second declaration anywhere.
pub type PolicyProfileId = PolicyProfile;
