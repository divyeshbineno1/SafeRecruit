//! Self-tests for the direction checker over SYNTHETIC graphs — so the guard is proven correct
//! (including the async-trait-in-domain rejection and dev-edge pruning) without polluting the real
//! workspace or waiting for P2's sqlx edge.

use std::collections::BTreeMap;

use xtask::dep_direction::{
    DepEdge, Layer, Violation, check, check_graph, layer_of_path, reachable_non_dev,
};

fn edge(to: &str) -> DepEdge {
    DepEdge {
        to: to.to_string(),
        dev_only: false,
    }
}

fn dev_edge(to: &str) -> DepEdge {
    DepEdge {
        to: to.to_string(),
        dev_only: true,
    }
}

/// A clean, correctly-layered graph produces no violations.
#[test]
fn clean_graph_has_no_violations() {
    let members = BTreeMap::from([
        ("domain".to_string(), Layer::Domain),
        ("application".to_string(), Layer::Application),
        ("out-persistence".to_string(), Layer::Adapter),
        ("api".to_string(), Layer::Composition),
    ]);
    let adj = BTreeMap::from([
        ("domain".to_string(), vec![edge("serde")]),
        (
            "application".to_string(),
            vec![edge("domain"), edge("figment")],
        ),
        (
            "out-persistence".to_string(),
            vec![edge("application"), edge("domain")],
        ),
        ("api".to_string(), vec![edge("application"), edge("domain")]),
    ]);
    assert!(check_graph(&members, &adj).is_ok());
}

/// A planted `domain -> tokio` NORMAL edge is a forbidden-inward violation.
#[test]
fn domain_to_tokio_is_a_violation() {
    let members = BTreeMap::from([("domain".to_string(), Layer::Domain)]);
    let adj = BTreeMap::from([("domain".to_string(), vec![edge("serde"), edge("tokio")])]);
    let err = check_graph(&members, &adj).unwrap_err();
    assert!(
        has(&err, "domain", "tokio"),
        "expected domain->tokio violation, got {err:?}"
    );
}

/// A planted `domain -> async-trait` NORMAL edge is ALSO a violation (async-trait is forbidden
/// inward — the domain dep set is exactly the six pure crates).
#[test]
fn domain_to_async_trait_is_a_violation() {
    let members = BTreeMap::from([("domain".to_string(), Layer::Domain)]);
    let adj = BTreeMap::from([("domain".to_string(), vec![edge("async-trait")])]);
    let err = check_graph(&members, &adj).unwrap_err();
    assert!(has(&err, "domain", "async-trait"));
}

/// A forbidden crate reachable only TRANSITIVELY through the non-dev closure is still caught.
#[test]
fn domain_transitive_forbidden_is_a_violation() {
    let members = BTreeMap::from([("domain".to_string(), Layer::Domain)]);
    let adj = BTreeMap::from([
        ("domain".to_string(), vec![edge("some-helper")]),
        ("some-helper".to_string(), vec![edge("sqlx")]),
    ]);
    let err = check_graph(&members, &adj).unwrap_err();
    assert!(has(&err, "domain", "sqlx"));
}

/// A `domain -> testkit` DEV edge is IGNORED: testkit's own application/figment deps must never
/// surface as a domain violation (non-dev closure only).
#[test]
fn domain_dev_edge_to_testkit_is_ignored() {
    let members = BTreeMap::from([
        ("domain".to_string(), Layer::Domain),
        ("testkit".to_string(), Layer::Testkit),
    ]);
    let adj = BTreeMap::from([
        (
            "domain".to_string(),
            vec![edge("serde"), dev_edge("testkit")],
        ),
        // testkit (reached only via the dev edge) pulls figment — which must NOT enter the closure.
        (
            "testkit".to_string(),
            vec![edge("application"), edge("figment")],
        ),
        ("application".to_string(), vec![edge("figment")]),
    ]);
    let closure = reachable_non_dev("domain", &adj);
    assert!(closure.contains("serde"));
    assert!(!closure.contains("testkit"), "dev edge must be pruned");
    assert!(
        !closure.contains("figment"),
        "transitive-via-dev must be pruned"
    );
    assert!(check_graph(&members, &adj).is_ok());
}

/// `application -> sqlx` is only meaningful as a domain concern; here we assert an OUTWARD member
/// edge fails: an adapter must not depend on a composition root.
#[test]
fn adapter_to_composition_is_outward_violation() {
    let members = BTreeMap::from([
        ("out-persistence".to_string(), Layer::Adapter),
        ("api".to_string(), Layer::Composition),
    ]);
    let adj = BTreeMap::from([("out-persistence".to_string(), vec![edge("api")])]);
    let err = check_graph(&members, &adj).unwrap_err();
    assert!(has(&err, "out-persistence", "api"));
}

/// The domain depending outward on the application also fails the layer rule.
#[test]
fn domain_to_application_is_outward_violation() {
    let members = BTreeMap::from([
        ("domain".to_string(), Layer::Domain),
        ("application".to_string(), Layer::Application),
    ]);
    let adj = BTreeMap::from([("domain".to_string(), vec![edge("application")])]);
    let err = check_graph(&members, &adj).unwrap_err();
    assert!(has(&err, "domain", "application"));
}

#[test]
fn layer_classification_by_path() {
    assert_eq!(
        layer_of_path("/repo/crates/domain/Cargo.toml"),
        Layer::Domain
    );
    assert_eq!(
        layer_of_path("/repo/crates/application/Cargo.toml"),
        Layer::Application
    );
    assert_eq!(
        layer_of_path("/repo/crates/adapters/out-persistence/Cargo.toml"),
        Layer::Adapter
    );
    assert_eq!(
        layer_of_path("/repo/crates/cli/Cargo.toml"),
        Layer::Composition
    );
    assert_eq!(
        layer_of_path("/repo/crates/testkit/Cargo.toml"),
        Layer::Testkit
    );
    assert_eq!(layer_of_path("/repo/xtask/Cargo.toml"), Layer::Tool);
}

/// The full `check()` wiring (metadata -> layers + non-dev adjacency -> rules) passes on the REAL
/// resolved workspace graph. Exercises `check`/`build_adjacency`/`member_layers` end-to-end.
#[test]
fn check_passes_on_real_workspace() {
    let meta = cargo_metadata::MetadataCommand::new()
        .exec()
        .expect("cargo metadata");
    assert!(
        check(&meta).is_ok(),
        "the real workspace must satisfy the direction rules"
    );
}

fn has(violations: &[Violation], crate_name: &str, dep: &str) -> bool {
    violations
        .iter()
        .any(|v| v.crate_name == crate_name && v.offending_dep == dep)
}
