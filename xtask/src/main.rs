//! `cargo xtask <command>`:
//!   - `check-deps` — enforce the dependency-direction invariant over the resolved workspace graph.
//!   - `check-handlers` — the handler-purity arch-check (handlers never touch frontier/policy/render
//!     machinery).
//!   - `gen-openapi` — emit the served contract docs (OpenAPI + graph/events JSON Schemas) into
//!     `web/src/lib/api/` for the P7 client codegen.

use std::path::PathBuf;

use anyhow::{Result, bail};

use xtask::{dep_direction, gen_openapi, handler_purity};

const USAGE: &str =
    "usage: cargo xtask <command>  (available: check-deps, check-handlers, gen-openapi)";

fn main() -> Result<()> {
    let command = std::env::args().nth(1).unwrap_or_default();
    match command.as_str() {
        "check-deps" => check_deps(),
        "check-handlers" => check_handlers(),
        "gen-openapi" => gen_openapi_cmd(),
        "" => bail!("{USAGE}"),
        other => bail!("unknown xtask command `{other}` ({USAGE})"),
    }
}

fn workspace_root() -> Result<PathBuf> {
    let meta = cargo_metadata::MetadataCommand::new()
        .no_deps()
        .exec()
        .map_err(|e| anyhow::anyhow!("failed to run `cargo metadata`: {e}"))?;
    Ok(meta.workspace_root.into_std_path_buf())
}

fn check_deps() -> Result<()> {
    let meta = cargo_metadata::MetadataCommand::new()
        .exec()
        .map_err(|e| anyhow::anyhow!("failed to run `cargo metadata`: {e}"))?;

    match dep_direction::check(&meta) {
        Ok(()) => {
            println!("dependency-direction check passed (all edges inward; domain closure clean)");
            Ok(())
        }
        Err(violations) => {
            for v in &violations {
                eprintln!(
                    "dependency-direction violation: crate `{}` (layer={:?}) must not depend on `{}` ({})",
                    v.crate_name, v.layer, v.offending_dep, v.reason
                );
            }
            bail!(
                "{} dependency-direction violation(s) found",
                violations.len()
            );
        }
    }
}

fn check_handlers() -> Result<()> {
    let root = workspace_root()?;
    let found = handler_purity::check_dir(&root)?;
    if found.is_empty() {
        println!(
            "handler-purity check passed ({} references none of the {} forbidden identifiers)",
            handler_purity::SCAN_DIR,
            handler_purity::FORBIDDEN.len()
        );
        Ok(())
    } else {
        for v in &found {
            eprintln!(
                "handler-purity violation: `{}` references `{}` (the HTTP adapter is a thin ACL — move the logic into ScanService/PolicyGate)",
                v.file, v.token
            );
        }
        bail!("{} handler-purity violation(s) found", found.len());
    }
}

fn gen_openapi_cmd() -> Result<()> {
    let root = workspace_root()?;
    let written = gen_openapi::emit(&root)?;
    for path in &written {
        println!("wrote {}", path.display());
    }
    Ok(())
}
