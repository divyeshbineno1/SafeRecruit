//! The figment config loader. Selects the profile from `POLICY_PROFILE` (fail-closed when unset),
//! then merges `defaults < saferecruit.toml < SAFERECRUIT_-prefixed env < bare ecosystem env`.
//! The three bare ecosystem keys (`DATABASE_URL`, `SEARXNG_URL`) win last because sqlx and every
//! operator expect a bare `DATABASE_URL` — there is no `SAFERECRUIT_`-prefixed alias for them.

use figment::Figment;
use figment::providers::{Env, Format, Serialized, Toml};

use crate::policy::boot_guard::DataClassification;
use domain::PolicyProfile;

/// Resolved application configuration.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppConfig {
    /// The resolved profile (authoritative source is the `POLICY_PROFILE` env var).
    pub policy_profile: PolicyProfile,
    /// A bare `DATABASE_URL`, parsed-not-connected by the boot guard.
    pub database_url: Option<String>,
    /// A bare `SEARXNG_URL`, forward-looking (parsed-not-connected).
    pub searxng_url: Option<String>,
    /// How the data this process will touch is classified.
    #[serde(default)]
    pub data_classification: DataClassification,
    /// Explicit opt-in to pair `dev` with an unclassified store.
    #[serde(default)]
    pub allow_real_data: bool,
}

impl AppConfig {
    /// Per-profile defaults, before toml/env overlay.
    #[must_use]
    pub fn defaults_for(profile: PolicyProfile) -> Self {
        Self {
            policy_profile: profile,
            database_url: None,
            searxng_url: None,
            data_classification: DataClassification::Synthetic,
            allow_real_data: false,
        }
    }
}

/// Which layer supplied a config value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConfigSource {
    /// A compiled-in per-profile default.
    Default,
    /// The `saferecruit.toml` file.
    Toml,
    /// An environment variable.
    Env,
}

/// Config-loading errors. Fail-closed: an unset `POLICY_PROFILE` is an error, never a permissive
/// default.
#[derive(thiserror::Error, Debug)]
pub enum ConfigError {
    /// `POLICY_PROFILE` was not set.
    #[error("POLICY_PROFILE must be set explicitly (dev|compliant|prod); refusing to default")]
    MissingPolicyProfile,
    /// `POLICY_PROFILE` held an unrecognised value.
    #[error("unknown POLICY_PROFILE `{0}` (expected dev|compliant|prod)")]
    UnknownProfile(String),
    /// A `DATABASE_URL` could not be parsed.
    #[error("invalid DATABASE_URL: {0}")]
    InvalidDatastoreUrl(String),
    /// A figment extraction/merge error. Boxed: `figment::Error` is ~208 bytes, and keeping it
    /// inline would bloat every `Result<_, ConfigError>` (clippy::result_large_err).
    #[error("configuration error: {0}")]
    Figment(Box<figment::Error>),
}

impl From<figment::Error> for ConfigError {
    fn from(e: figment::Error) -> Self {
        ConfigError::Figment(Box::new(e))
    }
}

/// Parse a raw `POLICY_PROFILE` value, normalising case. Unknown values are rejected explicitly.
fn parse_profile(raw: &str) -> Result<PolicyProfile, ConfigError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "dev" => Ok(PolicyProfile::Dev),
        "compliant" => Ok(PolicyProfile::Compliant),
        "prod" => Ok(PolicyProfile::Prod),
        other => Err(ConfigError::UnknownProfile(other.to_string())),
    }
}

/// Resolve a profile from an optional raw value (fail-closed). `None` (env unset) is a hard error;
/// this is the single choke point for the "never default to permissive" rule, and it is directly
/// unit-testable without touching process env.
pub fn resolve_profile(raw: Option<&str>) -> Result<PolicyProfile, ConfigError> {
    match raw {
        None => Err(ConfigError::MissingPolicyProfile),
        Some(s) => parse_profile(s),
    }
}

/// Build the standard layered figment for a resolved profile. Public as an inspection/test seam so
/// callers can assert per-value provenance without mutating process env.
#[must_use]
pub fn base_figment(profile: PolicyProfile) -> Figment {
    Figment::from(Serialized::defaults(AppConfig::defaults_for(profile)))
        .merge(Toml::file("saferecruit.toml"))
        .merge(Env::prefixed("SAFERECRUIT_").only(&["data_classification", "allow_real_data"]))
        .merge(Env::raw().only(&["database_url", "searxng_url"]))
}

/// Load config from the process environment. Reads `POLICY_PROFILE` first (fail-closed), then
/// overlays toml + env.
pub fn load_config() -> Result<AppConfig, ConfigError> {
    let raw = std::env::var("POLICY_PROFILE").ok();
    let profile = resolve_profile(raw.as_deref())?;
    load_config_from(base_figment(profile))
}

/// Extract an [`AppConfig`] from an explicitly-constructed figment (test seam).
pub fn load_config_from(f: Figment) -> Result<AppConfig, ConfigError> {
    f.extract().map_err(ConfigError::from)
}

/// Report which layer supplied a given dotted config key (per-value provenance from figment
/// metadata). Returns `None` if the key is absent.
#[must_use]
pub fn provenance(f: &Figment, key: &str) -> Option<ConfigSource> {
    f.find_metadata(key).map(|m| {
        let name = m.name.to_ascii_lowercase();
        if name.contains("environment") {
            ConfigSource::Env
        } else if name.contains("toml") {
            ConfigSource::Toml
        } else {
            ConfigSource::Default
        }
    })
}
