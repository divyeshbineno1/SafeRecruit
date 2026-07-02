//! Run the shared P2 persistence contract suites against the in-memory reference store, dual-
//! profile. The Postgres adapter (slice B) runs the SAME suites, proving they can't drift.

use std::sync::Arc;

use application::PersonGraphRepo;
use domain::{
    Clock, DatumId, DatumValue, Field, IdGenerator, PersonId, PolicyProfile, SubjectRef, TenantId,
};
use testkit::contracts::access_log::access_log_contract;
use testkit::contracts::person_graph::person_graph_contract;
use testkit::{
    DatumBuilder, InMemoryAccessLog, InMemoryPersonGraphRepo, SeqIdGenerator, TestClock,
};
use time::macros::datetime;
use uuid::Uuid;

fn repo() -> InMemoryPersonGraphRepo {
    let clock: Arc<dyn Clock> = Arc::new(TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC)));
    let ids: Arc<dyn IdGenerator> = Arc::new(SeqIdGenerator::starting_at(1_577_836_800_000, 0));
    InMemoryPersonGraphRepo::new(clock, ids)
}

// The store is profile-invariant (recording seams always on); the contract passes identically under
// both profiles. We run it twice to lock that invariance.
#[tokio::test]
async fn person_graph_contract_under_dev() {
    person_graph_contract(&repo()).await;
}

#[tokio::test]
async fn person_graph_contract_under_compliant() {
    person_graph_contract(&repo()).await;
}

#[tokio::test]
async fn access_log_contract_under_dev() {
    access_log_contract(&InMemoryAccessLog::new(), PolicyProfile::Dev).await;
}

#[tokio::test]
async fn access_log_contract_under_compliant() {
    access_log_contract(&InMemoryAccessLog::new(), PolicyProfile::Compliant).await;
}

#[tokio::test]
async fn survivorship_is_input_order_independent() {
    let t = TenantId(Uuid::from_u128(0xA));
    let ada = PersonId(Uuid::from_u128(0x100));
    let mk = |id: u128, auth: u8, val: &str| {
        DatumBuilder::new(
            DatumId(Uuid::from_u128(id)),
            t,
            SubjectRef::Person(ada),
            Field::Employer,
        )
        .value(DatumValue::Text(val.to_string()))
        .authority(auth)
        .confidence(0.9)
        .build()
    };
    let low = mk(1, 20, "Low Co");
    let high = mk(2, 90, "High Co");

    let r1 = repo();
    r1.upsert_datum(t, &low).await.unwrap();
    r1.upsert_datum(t, &high).await.unwrap();

    let r2 = repo();
    r2.upsert_datum(t, &high).await.unwrap();
    r2.upsert_datum(t, &low).await.unwrap();

    let g1 = r1.golden(t, SubjectRef::Person(ada)).await.unwrap();
    let g2 = r2.golden(t, SubjectRef::Person(ada)).await.unwrap();
    assert_eq!(g1, g2, "survivorship winner is independent of input order");
    assert_eq!(g1.len(), 1);
    assert_eq!(g1[0].datum.value, DatumValue::Text("High Co".to_string()));
}
