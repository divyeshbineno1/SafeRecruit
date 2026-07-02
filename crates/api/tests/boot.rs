//! The API composition root runs the SAME fail-fast boot sequence as the CLI. These headless tests
//! drive the `saferecruit-api` binary to prove the boot guard protects the API entrypoint too.

use assert_cmd::Command;
use predicates::str::contains;

fn api() -> Command {
    Command::cargo_bin("saferecruit-api").unwrap()
}

#[test]
fn dev_loopback_boots_ok() {
    api()
        .env("POLICY_PROFILE", "dev")
        .env(
            "DATABASE_URL",
            "postgres://saferecruit:pw@localhost:5432/saferecruit",
        )
        .env("SAFERECRUIT_DATA_CLASSIFICATION", "synthetic")
        .assert()
        .success();
}

#[test]
fn dev_refuses_remote() {
    api()
        .env("POLICY_PROFILE", "dev")
        .env(
            "DATABASE_URL",
            "postgres://u:p@db.prod.internal:5432/candidates",
        )
        .assert()
        .failure()
        .stderr(contains("refuses to boot against a non-local datastore"));
}

#[test]
fn missing_profile_fails_closed() {
    api()
        .env_remove("POLICY_PROFILE")
        .assert()
        .failure()
        .stderr(contains("must be set"));
}
