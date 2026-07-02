//! Headless proof that `saferecruit doctor` runs the boot guard end-to-end: dev refuses a
//! prod-shaped `DATABASE_URL`, accepts loopback+synthetic, and fails closed on a missing profile.

use assert_cmd::Command;
use predicates::str::contains;

fn doctor() -> Command {
    let mut c = Command::cargo_bin("saferecruit").unwrap();
    c.arg("doctor");
    c
}

#[test]
fn dev_refuses_prod_shaped_url() {
    doctor()
        .env("POLICY_PROFILE", "dev")
        .env(
            "DATABASE_URL",
            "postgres://u:p@db.prod.internal:5432/candidates",
        )
        .env("SAFERECRUIT_DATA_CLASSIFICATION", "synthetic")
        .assert()
        .failure()
        .stderr(contains("refuses to boot against a non-local datastore"));
}

#[test]
fn dev_accepts_loopback_synthetic() {
    doctor()
        .env("POLICY_PROFILE", "dev")
        .env(
            "DATABASE_URL",
            "postgres://saferecruit:pw@localhost:5432/saferecruit",
        )
        .env("SAFERECRUIT_DATA_CLASSIFICATION", "synthetic")
        .assert()
        .success()
        .stdout(contains("boot ok"))
        .stdout(contains("datastore=loopback"));
}

#[test]
fn missing_profile_fails_closed() {
    doctor()
        .env_remove("POLICY_PROFILE")
        .assert()
        .failure()
        .stderr(contains("must be set"));
}
