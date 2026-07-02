//! `cargo xtask <command>`. Currently: `check-deps` — enforce the dependency-direction invariant
//! over the real resolved workspace graph.

use anyhow::{Result, bail};

use xtask::dep_direction;

fn main() -> Result<()> {
    let command = std::env::args().nth(1).unwrap_or_default();
    match command.as_str() {
        "check-deps" => check_deps(),
        "" => bail!("usage: cargo xtask <command>  (available: check-deps)"),
        other => bail!("unknown xtask command `{other}` (available: check-deps)"),
    }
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
