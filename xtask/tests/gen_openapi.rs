//! The contract-doc drift gate: the committed `web/src/lib/api/*.json` files must be byte-identical
//! to a fresh render of what the server serves. If this fails, run `cargo xtask gen-openapi` and
//! commit — the TS client + SSE Zod are generated from these files and must never drift silently.

use xtask::gen_openapi::{
    EVENTS_SCHEMA_PATH, GRAPH_SCHEMA_PATH, OPENAPI_PATH, drift, rendered_docs,
};

fn workspace_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

#[test]
fn rendered_docs_are_deterministic() {
    assert_eq!(rendered_docs(), rendered_docs());
}

#[test]
fn rendered_docs_cover_all_three_contract_files() {
    let paths: Vec<&str> = rendered_docs().iter().map(|(p, _)| *p).collect();
    assert_eq!(
        paths,
        vec![OPENAPI_PATH, GRAPH_SCHEMA_PATH, EVENTS_SCHEMA_PATH]
    );
    for (_, content) in rendered_docs() {
        let v: serde_json::Value = serde_json::from_str(&content).expect("valid JSON");
        assert!(v.is_object(), "each doc is a JSON object");
        assert!(
            content.ends_with('\n'),
            "trailing newline (editor/POSIX-stable)"
        );
    }
}

#[test]
fn committed_contract_docs_do_not_drift_from_the_served_ones() {
    let mismatches = drift(&workspace_root());
    assert!(
        mismatches.is_empty(),
        "contract docs drifted — run `cargo xtask gen-openapi` and commit:\n{}",
        mismatches.join("\n")
    );
}
