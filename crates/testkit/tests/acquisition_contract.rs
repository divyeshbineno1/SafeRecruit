//! Runs the shared P3 acquisition contract suites against the in-memory reference fakes, under both
//! politeness postures (store/connector semantics are profile-invariant — recording seams always
//! on). Slice B re-runs the SAME suites against FsRawStore + PublicWebConnector-over-wiremock.

use std::sync::Arc;

use domain::{FetchContext, PolitenessDecision, ScanId, TenantId};
use testkit::contracts::raw_store::raw_store_contract;
use testkit::contracts::source_connector::source_connector_contract;
use testkit::{FakeSourceConnector, InMemoryRawStore, SeqIdGenerator, TestClock};
use time::macros::datetime;
use uuid::Uuid;

fn ctx(politeness: PolitenessDecision) -> FetchContext {
    FetchContext {
        tenant_id: TenantId(Uuid::from_u128(0xA)),
        scan_id: ScanId(Uuid::from_u128(0x5)),
        clock: Arc::new(TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC))),
        ids: Arc::new(SeqIdGenerator::starting_at(1_577_836_800_000, 0)),
        politeness,
    }
}

#[tokio::test]
async fn in_memory_raw_store_passes_contract() {
    let store = InMemoryRawStore::new();
    raw_store_contract(&store).await;
}

#[tokio::test]
async fn fake_source_connector_passes_contract_dual_profile() {
    for politeness in [PolitenessDecision::strict(), PolitenessDecision::relaxed()] {
        let store = Arc::new(InMemoryRawStore::new());
        let conn = FakeSourceConnector::new(store.clone(), b"<html>hi</html>".to_vec(), Vec::new());
        source_connector_contract(
            &conn,
            &*store,
            &ctx(politeness),
            "https://ok.test/profile",
            "https://blocked.test/blocked",
        )
        .await;
    }
}
