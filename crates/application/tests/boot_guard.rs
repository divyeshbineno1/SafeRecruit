//! Boot-guard behaviour + datastore parsing. The guard is a fail-safe seam: dev refuses remote /
//! prod-shaped / real-PII; compliant accepts remote (proving it is profile-specific, not a no-op).

use application::{
    BootContext, BootGuardError, DataClassification, DatastoreDescriptor, HostClass, PolicyGate,
    ProfileGate,
};
use domain::PolicyProfile;
use proptest::prelude::*;

fn ctx(
    profile: PolicyProfile,
    url: Option<&str>,
    class: DataClassification,
    allow: bool,
) -> BootContext {
    BootContext {
        profile,
        datastore: url.map(|u| DatastoreDescriptor::parse(u).unwrap()),
        data_classification: class,
        allow_real_data: allow,
    }
}

#[test]
fn dev_refuses_remote_host() {
    let c = ctx(
        PolicyProfile::Dev,
        Some("postgres://u:p@db.prod.internal:5432/candidates"),
        DataClassification::Synthetic,
        false,
    );
    assert!(matches!(
        ProfileGate::dev().boot_guard(&c),
        Err(BootGuardError::DevRefusesRemoteDatastore { .. })
    ));
}

#[test]
fn dev_allows_loopback_synthetic() {
    let c = ctx(
        PolicyProfile::Dev,
        Some("postgres://saferecruit:pw@localhost:5432/saferecruit"),
        DataClassification::Synthetic,
        false,
    );
    assert!(ProfileGate::dev().boot_guard(&c).is_ok());
}

#[test]
fn dev_refuses_real_pii_even_with_allow() {
    let c = ctx(
        PolicyProfile::Dev,
        Some("postgres://saferecruit:pw@localhost:5432/saferecruit"),
        DataClassification::RealPii,
        true, // allow_real_data can NEVER override PII
    );
    assert!(matches!(
        ProfileGate::dev().boot_guard(&c),
        Err(BootGuardError::DevRefusesRealPii {
            class: DataClassification::RealPii
        })
    ));
}

#[test]
fn dev_no_datastore_ok() {
    let c = ctx(
        PolicyProfile::Dev,
        None,
        DataClassification::Synthetic,
        false,
    );
    assert!(ProfileGate::dev().boot_guard(&c).is_ok());
}

#[test]
fn dev_unknown_refused_unless_allowed() {
    let refused = ctx(
        PolicyProfile::Dev,
        Some("postgres://.@localhost/db"),
        DataClassification::Unknown,
        false,
    );
    assert!(matches!(
        ProfileGate::dev().boot_guard(&refused),
        Err(BootGuardError::DevRefusesRealPii {
            class: DataClassification::Unknown
        })
    ));

    let allowed = ctx(
        PolicyProfile::Dev,
        Some("postgres://.@localhost/db"),
        DataClassification::Unknown,
        true,
    );
    assert!(ProfileGate::dev().boot_guard(&allowed).is_ok());
}

#[test]
fn dev_refuses_sslmode_require_remote() {
    let c = ctx(
        PolicyProfile::Dev,
        Some("postgres://u:p@db.example.com:5432/db?sslmode=require"),
        DataClassification::Synthetic,
        false,
    );
    assert!(matches!(
        ProfileGate::dev().boot_guard(&c),
        Err(BootGuardError::DevRefusesProdShape { .. })
    ));
}

#[test]
fn dev_treats_rfc1918_as_remote() {
    for host in ["10.0.0.5", "192.168.1.10", "172.16.9.9"] {
        let url = format!("postgres://u:p@{host}:5432/db");
        let c = ctx(
            PolicyProfile::Dev,
            Some(&url),
            DataClassification::Synthetic,
            false,
        );
        assert!(
            matches!(
                ProfileGate::dev().boot_guard(&c),
                Err(BootGuardError::DevRefusesRemoteDatastore { .. })
            ),
            "RFC1918 host {host} must be Remote"
        );
    }
}

#[test]
fn compliant_allows_remote() {
    let c = ctx(
        PolicyProfile::Compliant,
        Some("postgres://u:p@db.prod.internal:5432/candidates"),
        DataClassification::RealPii,
        false,
    );
    assert!(
        ProfileGate::compliant().boot_guard(&c).is_ok(),
        "only dev refuses remote; compliant accepts it"
    );
}

#[test]
fn parse_ipv6_loopback() {
    let d = DatastoreDescriptor::parse("postgres://[::1]:5432/db").unwrap();
    assert_eq!(d.host_class(), HostClass::Loopback);
}

#[test]
fn parse_docker_service_host() {
    let d = DatastoreDescriptor::parse("postgres://u@postgres:5432/db").unwrap();
    assert_eq!(d.host_class(), HostClass::LocalDocker);
}

#[test]
fn parse_rejects_garbage() {
    assert!(matches!(
        DatastoreDescriptor::parse("not a url"),
        Err(application::ConfigError::InvalidDatastoreUrl(_))
    ));
}

proptest! {
    /// The dev boot guard is total: Ok XOR a typed error, never a panic, and never Ok for a Remote
    /// host under a non-PII classification.
    #[test]
    fn prop_boot_guard_totality(
        host in "[a-z][a-z0-9.-]{0,18}[a-z0-9]",
        ssl in prop::option::of(prop::sample::select(vec!["require", "disable", "verify-full"])),
        class_ix in 0u8..4,
    ) {
        let class = match class_ix {
            0 => DataClassification::Synthetic,
            1 => DataClassification::Fixture,
            2 => DataClassification::RealPii,
            _ => DataClassification::Unknown,
        };
        let url = match &ssl {
            Some(m) => format!("postgres://u:p@{host}:5432/db?sslmode={m}"),
            None => format!("postgres://u:p@{host}:5432/db"),
        };
        let datastore = DatastoreDescriptor::parse(&url).ok();
        let c = BootContext {
            profile: PolicyProfile::Dev,
            datastore: datastore.clone(),
            data_classification: class,
            allow_real_data: false,
        };
        let res = ProfileGate::dev().boot_guard(&c);
        if let Some(d) = &datastore
            && d.host_class() == HostClass::Remote
        {
            prop_assert!(res.is_err(), "dev must never accept a Remote host");
        }
    }

    /// Parsing arbitrary strings never panics — it returns Ok or a typed ConfigError.
    #[test]
    fn prop_datastore_parse_no_panic(s in ".*") {
        let _ = DatastoreDescriptor::parse(&s);
    }
}
