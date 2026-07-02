//! Drive the `xtask` binary end-to-end so the CLI wiring (arg parsing + `check-deps` on the real
//! resolved graph) is exercised, not just the checker core.

use assert_cmd::Command;
use predicates::str::contains;

fn xtask() -> Command {
    let mut c = Command::cargo_bin("xtask").unwrap();
    // Run from the workspace root so `cargo metadata` resolves this workspace.
    c.current_dir(env!("CARGO_MANIFEST_DIR"));
    c
}

#[test]
fn check_deps_passes_on_real_graph() {
    xtask()
        .arg("check-deps")
        .assert()
        .success()
        .stdout(contains("dependency-direction check passed"));
}

#[test]
fn unknown_command_fails() {
    xtask()
        .arg("frobnicate")
        .assert()
        .failure()
        .stderr(contains("unknown xtask command"));
}

#[test]
fn no_command_prints_usage() {
    xtask()
        .assert()
        .failure()
        .stderr(contains("usage: cargo xtask"));
}
