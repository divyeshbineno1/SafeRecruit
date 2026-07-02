//! The in-memory `ScanRepo`/`ReportRepo` fakes must pass the shared contracts — the same suites the
//! Postgres adapters run against in P6-B, so the fakes cannot drift.

use testkit::contracts::report_repo::report_repo_contract;
use testkit::contracts::scan_repo::scan_repo_contract;
use testkit::{InMemoryReportRepo, InMemoryScanRepo};

#[tokio::test]
async fn in_memory_scan_repo_passes_contract() {
    scan_repo_contract(&InMemoryScanRepo::new()).await;
}

#[tokio::test]
async fn in_memory_report_repo_passes_contract() {
    report_repo_contract(&InMemoryReportRepo::new()).await;
}
