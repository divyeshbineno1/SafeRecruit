//! Config loader: fail-closed profile resolution + layered override precedence + per-value
//! provenance. Env-reading tests use `figment::Jail` (a global-locked, self-restoring scope) so
//! they neither leak nor mutate the ambient process environment unsafely.

use application::{
    ConfigError, ConfigSource, DataClassification, base_figment, load_config_from, provenance,
    resolve_profile,
};
use domain::PolicyProfile;
use figment::Jail;

#[test]
fn missing_profile_is_error() {
    assert!(matches!(
        resolve_profile(None),
        Err(ConfigError::MissingPolicyProfile)
    ));
}

#[test]
fn unknown_profile_is_error() {
    assert!(matches!(
        resolve_profile(Some("staging")),
        Err(ConfigError::UnknownProfile(_))
    ));
}

#[test]
fn mixed_case_profile_normalises() {
    assert_eq!(resolve_profile(Some("DEV")).unwrap(), PolicyProfile::Dev);
    assert_eq!(
        resolve_profile(Some("Compliant")).unwrap(),
        PolicyProfile::Compliant
    );
}

#[test]
fn bare_database_url_overrides_toml() {
    Jail::expect_with(|jail| {
        jail.clear_env(); // start from a known-empty environment
        jail.create_file(
            "saferecruit.toml",
            "database_url = \"postgres://toml-host/db\"",
        )?;
        jail.set_env("DATABASE_URL", "postgres://env-host/db");
        let f = base_figment(PolicyProfile::Dev);
        let cfg = load_config_from(f.clone()).unwrap();
        assert_eq!(cfg.database_url.as_deref(), Some("postgres://env-host/db"));
        assert_eq!(provenance(&f, "database_url"), Some(ConfigSource::Env));
        Ok(())
    });
}

#[test]
fn prefixed_app_knob_overrides_toml() {
    Jail::expect_with(|jail| {
        jail.clear_env();
        jail.create_file("saferecruit.toml", "data_classification = \"fixture\"")?;
        jail.set_env("SAFERECRUIT_DATA_CLASSIFICATION", "real_pii");
        let f = base_figment(PolicyProfile::Dev);
        let cfg = load_config_from(f.clone()).unwrap();
        assert_eq!(cfg.data_classification, DataClassification::RealPii);
        assert_eq!(
            provenance(&f, "data_classification"),
            Some(ConfigSource::Env)
        );
        Ok(())
    });
}

#[test]
fn toml_value_used_when_no_env_override() {
    Jail::expect_with(|jail| {
        jail.clear_env();
        jail.create_file("saferecruit.toml", "searxng_url = \"http://searx.local\"")?;
        let f = base_figment(PolicyProfile::Dev);
        let cfg = load_config_from(f.clone()).unwrap();
        assert_eq!(cfg.searxng_url.as_deref(), Some("http://searx.local"));
        assert_eq!(provenance(&f, "searxng_url"), Some(ConfigSource::Toml));
        Ok(())
    });
}

#[test]
fn defaults_when_nothing_set() {
    Jail::expect_with(|jail| {
        jail.clear_env();
        let f = base_figment(PolicyProfile::Compliant);
        let cfg = load_config_from(f.clone()).unwrap();
        assert_eq!(cfg.policy_profile, PolicyProfile::Compliant);
        assert_eq!(cfg.data_classification, DataClassification::Synthetic);
        assert_eq!(
            provenance(&f, "policy_profile"),
            Some(ConfigSource::Default)
        );
        Ok(())
    });
}
