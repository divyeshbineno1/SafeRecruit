//! Compile-time dependency-direction enforcement over the resolved `cargo_metadata` graph.
//!
//! Two rules, both computed over the NON-dev (`normal` + `build`) dependency graph — dev edges are
//! pruned so the intentional `domain <-> testkit` dev cycle never trips the guard:
//!   (a) **layer direction** — a workspace member may only depend on members at its own layer or
//!       inward (adapters -> application -> domain); an outward edge fails.
//!   (b) **domain forbidden-inward closure** — the pure domain's non-dev dependency CLOSURE must
//!       be disjoint from a denylist of I/O crates (and `async-trait`); the domain dep set is
//!       EXACTLY `{serde, thiserror, uuid, time, indexmap, rand}`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use cargo_metadata::{DependencyKind, Metadata};

/// The architectural layer of a workspace member, inferred from its manifest path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// The pure core.
    Domain,
    /// Use-cases + ports + platform.
    Application,
    /// Driving/driven adapters.
    Adapter,
    /// Composition roots (`api`, `cli`).
    Composition,
    /// The shared test kit (dev-only consumer; exempt from the outward check).
    Testkit,
    /// Standalone tooling (`xtask`; exempt).
    Tool,
}

impl Layer {
    /// The inward-ranking of a layer (lower = more inward). `None` for exempt layers
    /// (`Testkit`/`Tool`) which are not subject to the outward-edge rule.
    fn rank(self) -> Option<u8> {
        match self {
            Layer::Domain => Some(0),
            Layer::Application => Some(1),
            Layer::Adapter => Some(2),
            Layer::Composition => Some(3),
            Layer::Testkit | Layer::Tool => None,
        }
    }
}

/// Classify a workspace member by its `Cargo.toml` path.
#[must_use]
pub fn layer_of_path(manifest_path: &str) -> Layer {
    let p = manifest_path.replace('\\', "/");
    if p.contains("/crates/domain/") {
        Layer::Domain
    } else if p.contains("/crates/application/") {
        Layer::Application
    } else if p.contains("/crates/adapters/") {
        Layer::Adapter
    } else if p.contains("/crates/testkit/") {
        Layer::Testkit
    } else if p.contains("/crates/api/") || p.contains("/crates/cli/") {
        Layer::Composition
    } else if p.contains("/xtask/") {
        Layer::Tool
    } else {
        // Unknown paths default to Tool (exempt) rather than silently passing a real layer check.
        Layer::Tool
    }
}

/// Crates the pure domain's non-dev closure must NEVER contain. `async-trait` is included on
/// purpose: async DRIVEN ports live in `crates/application`, so the domain never needs it.
pub const DOMAIN_FORBIDDEN: &[&str] = &[
    "tokio",
    "sqlx",
    "reqwest",
    "hyper",
    "http",
    "axum",
    "tower",
    "tower-http",
    "tokio-stream",
    "chromiumoxide",
    "scraper",
    "lol_html",
    "tl",
    "governor",
    "texting_robots",
    "async-openai",
    "azure_identity",
    "azure_core",
    "pgvector",
    "tantivy",
    "testcontainers",
    "wiremock",
    "async-trait",
];

/// A single dependency edge with its dev-only flag (so the checker can prune dev edges).
#[derive(Debug, Clone)]
pub struct DepEdge {
    /// Target crate name.
    pub to: String,
    /// Whether the edge exists ONLY as a dev-dependency.
    pub dev_only: bool,
}

/// A discovered dependency-direction violation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// The offending member crate.
    pub crate_name: String,
    /// Its layer.
    pub layer: Layer,
    /// The dependency that violates the rule.
    pub offending_dep: String,
    /// A human-readable reason.
    pub reason: String,
}

/// The set of crate names reachable from `start` following ONLY non-dev edges (excluding `start`).
#[must_use]
pub fn reachable_non_dev(start: &str, adj: &BTreeMap<String, Vec<DepEdge>>) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut queue = VecDeque::new();
    queue.push_back(start.to_string());
    while let Some(node) = queue.pop_front() {
        if let Some(edges) = adj.get(&node) {
            for edge in edges {
                if edge.dev_only {
                    continue;
                }
                if seen.insert(edge.to.clone()) {
                    queue.push_back(edge.to.clone());
                }
            }
        }
    }
    seen
}

/// The rule engine, operating on a simple labelled graph so it is fully unit-testable without a
/// real `cargo metadata` payload.
///
/// * `members` — member crate name -> layer.
/// * `adj` — every crate (members + externals) -> its outgoing edges (with dev flags).
pub fn check_graph(
    members: &BTreeMap<String, Layer>,
    adj: &BTreeMap<String, Vec<DepEdge>>,
) -> Result<(), Vec<Violation>> {
    let mut violations = Vec::new();

    // (a) Layer direction — direct non-dev member->member edges must not point outward.
    for (name, &layer) in members {
        if let Some(edges) = adj.get(name) {
            for edge in edges {
                if edge.dev_only {
                    continue;
                }
                if let Some(&dep_layer) = members.get(&edge.to)
                    && is_outward(layer, dep_layer)
                {
                    violations.push(Violation {
                        crate_name: name.clone(),
                        layer,
                        offending_dep: edge.to.clone(),
                        reason: format!(
                            "points outward to {dep_layer:?}-layer crate `{}` (dependencies must point inward)",
                            edge.to
                        ),
                    });
                }
            }
        }
    }

    // (b) Domain forbidden-inward closure.
    for (name, &layer) in members {
        if layer == Layer::Domain {
            let closure = reachable_non_dev(name, adj);
            for forbidden in DOMAIN_FORBIDDEN {
                if closure.contains(*forbidden) {
                    violations.push(Violation {
                        crate_name: name.clone(),
                        layer,
                        offending_dep: (*forbidden).to_string(),
                        reason: "forbidden I/O crate for the domain layer".to_string(),
                    });
                }
            }
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

fn is_outward(from: Layer, to: Layer) -> bool {
    match (from.rank(), to.rank()) {
        (Some(a), Some(b)) => b > a,
        // Testkit/Tool endpoints are exempt from the outward rule.
        _ => false,
    }
}

/// Build the member-layer map + the non-dev adjacency from a real `cargo_metadata::Metadata`, then
/// run [`check_graph`].
pub fn check(meta: &Metadata) -> Result<(), Vec<Violation>> {
    let members = member_layers(meta);
    let adj = build_adjacency(meta);
    check_graph(&members, &adj)
}

fn member_layers(meta: &Metadata) -> BTreeMap<String, Layer> {
    meta.workspace_members
        .iter()
        .map(|id| {
            let pkg = &meta[id];
            (
                pkg.name.to_string(),
                layer_of_path(pkg.manifest_path.as_str()),
            )
        })
        .collect()
}

fn build_adjacency(meta: &Metadata) -> BTreeMap<String, Vec<DepEdge>> {
    let id_to_name: BTreeMap<_, _> = meta
        .packages
        .iter()
        .map(|p| (p.id.clone(), p.name.to_string()))
        .collect();

    let mut adj: BTreeMap<String, Vec<DepEdge>> = BTreeMap::new();
    let Some(resolve) = meta.resolve.as_ref() else {
        return adj;
    };

    for node in &resolve.nodes {
        let Some(from) = id_to_name.get(&node.id) else {
            continue;
        };
        let entry = adj.entry(from.clone()).or_default();
        for dep in &node.deps {
            let Some(to) = id_to_name.get(&dep.pkg) else {
                continue;
            };
            // An edge is "non-dev" if any of its kinds is Normal or Build. If dep_kinds is empty
            // (older metadata), treat it as a normal edge to stay conservative.
            let has_non_dev = dep.dep_kinds.is_empty()
                || dep
                    .dep_kinds
                    .iter()
                    .any(|k| matches!(k.kind, DependencyKind::Normal | DependencyKind::Build));
            entry.push(DepEdge {
                to: to.clone(),
                dev_only: !has_non_dev,
            });
        }
    }
    adj
}
