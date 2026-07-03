//! `cargo xtask gen-openapi` — emit the served contract docs (OpenAPI 3.1 + the graph/events JSON
//! Schemas) into `web/src/lib/api/` so the P7 TypeScript client + SSE Zod are GENERATED, not
//! hand-written. The emitted files hold the SAME JSON VALUES the running server serves at
//! `/openapi.json`, `/schema/graph.json` and `/schema/events.json` (the files are pretty-printed
//! with a trailing newline; the routes serve the compact axum `Json` encoding of the identical
//! `serde_json::Value`). A drift test regenerates and diffs the committed files, and the HTTP
//! tests pin the served values to the same generators, so the TS client can't drift silently.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// The emitted files, relative to the workspace root.
pub const OPENAPI_PATH: &str = "web/src/lib/api/openapi.json";
/// The graph JSON-Schema file.
pub const GRAPH_SCHEMA_PATH: &str = "web/src/lib/api/graph.schema.json";
/// The events JSON-Schema file.
pub const EVENTS_SCHEMA_PATH: &str = "web/src/lib/api/events.schema.json";

/// One emitted doc: its workspace-relative path and canonical byte content.
#[must_use]
pub fn rendered_docs() -> Vec<(&'static str, String)> {
    vec![
        (OPENAPI_PATH, canonical(&inbound_api::openapi_json())),
        (
            GRAPH_SCHEMA_PATH,
            canonical(&inbound_api::graph_schema_json()),
        ),
        (
            EVENTS_SCHEMA_PATH,
            canonical(&inbound_api::events_schema_json()),
        ),
    ]
}

/// Canonical on-disk form: pretty-printed (stable — `serde_json` objects are ordered maps) with a
/// trailing newline so editors/POSIX tools don't churn the files.
fn canonical(v: &serde_json::Value) -> String {
    let mut s = serde_json::to_string_pretty(v).unwrap_or_else(|_| "null".to_string());
    s.push('\n');
    s
}

/// Write the three docs under `workspace_root`, creating directories as needed. Returns the paths
/// written.
pub fn emit(workspace_root: &Path) -> Result<Vec<PathBuf>> {
    let mut written = Vec::new();
    for (rel, content) in rendered_docs() {
        let path = workspace_root.join(rel);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        std::fs::write(&path, content).with_context(|| format!("writing {}", path.display()))?;
        written.push(path);
    }
    Ok(written)
}

/// Diff the committed files against a fresh render. `Ok(mismatches)` — empty means in sync; a
/// missing file counts as a mismatch (never silently passes).
pub fn drift(workspace_root: &Path) -> Vec<String> {
    let mut mismatches = Vec::new();
    for (rel, expected) in rendered_docs() {
        let path = workspace_root.join(rel);
        match std::fs::read_to_string(&path) {
            Ok(actual) if actual == expected => {}
            Ok(_) => mismatches.push(format!("{rel}: committed file differs from the served doc")),
            Err(_) => mismatches.push(format!("{rel}: missing (run `cargo xtask gen-openapi`)")),
        }
    }
    mismatches
}
