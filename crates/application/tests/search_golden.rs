//! P5 search goldens: a Facet-mode "who worked at Acme" query over a small Ada cohort, snapshotted
//! under dev + compliant. Facet mode's order is (confidence DESC, id ASC) — a deterministic total
//! order INDEPENDENT of the lexical backend, so the golden is valid for both InMemorySearchIndex and
//! the Postgres adapter (proven equivalent by the shared contract). dev returns all facets; compliant
//! masks the redaction-flagged facet (same rank order — redaction masks values, never reorders). The
//! vector signal is absent in Facet mode, so `vector_rank` is null throughout (ANN never gates).

use std::sync::Arc;

use application::ports::person_graph::GoldenDatum;
use application::{Actor, Embedder, GoldenPersonView, ProfileGate, SearchService};
use domain::search::SearchQuery;
use domain::value::datum::{DatumValue, Field};
use domain::{
    CanonicalPersonId, DisplayName, EfSearch, FacetFilter, Limit, PersonId, RrfK, SearchMode,
    SubjectRef, TenantId,
};
use testkit::{DatumBuilder, FakeEmbedder, InMemoryAccessLog, InMemorySearchIndex, TestClock};
use time::macros::datetime;
use uuid::Uuid;

fn tenant() -> TenantId {
    TenantId(Uuid::from_u128(0x5EA6))
}
fn person(n: u128) -> CanonicalPersonId {
    CanonicalPersonId(PersonId(Uuid::from_u128(n)))
}

fn service(
    index: Arc<InMemorySearchIndex>,
    log: Arc<InMemoryAccessLog>,
    gate: ProfileGate,
) -> SearchService {
    SearchService::new(
        index,
        Arc::new(FakeEmbedder::new()) as Arc<dyn Embedder>,
        Arc::new(gate),
        log,
        Arc::new(TestClock::fixed(datetime!(2020-01-01 0:00 UTC))),
        RrfK::default(),
        EfSearch::default(),
    )
}

fn gd(person_id: u128, field: Field, value: &str, conf: f64, seq: u128) -> GoldenDatum {
    let p = PersonId(Uuid::from_u128(person_id));
    let datum = DatumBuilder::new(
        domain::DatumId(Uuid::from_u128(seq)),
        tenant(),
        SubjectRef::Person(p),
        field,
    )
    .value(DatumValue::Text(value.to_string()))
    .confidence(conf)
    .build();
    GoldenDatum {
        canonical: p,
        datum,
    }
}

fn view(id: u128, name: &str, golden: Vec<GoldenDatum>) -> GoldenPersonView {
    GoldenPersonView {
        canonical_person_id: person(id),
        display: Some(DisplayName(name.to_string())),
        golden,
    }
}

/// Reindex the canonical Ada cohort: Ada (Acme, mathematics, + a flagged 'religion' skill) at high
/// confidence, Bob (Acme, engineering) at lower confidence, Carol (Globex) — not an Acme match.
async fn reindex_cohort(svc: &SearchService) {
    svc.reindex_person(
        tenant(),
        &view(
            1,
            "Ada Lovelace",
            vec![
                gd(1, Field::Name, "Ada Lovelace", 0.98, 0x101),
                gd(1, Field::Employer, "Acme Corp", 0.95, 0x102),
                gd(1, Field::Skill, "mathematics", 0.95, 0x103),
                gd(1, Field::Skill, "religion studies", 0.95, 0x104), // redaction-flagged
            ],
        ),
    )
    .await
    .unwrap();
    svc.reindex_person(
        tenant(),
        &view(
            2,
            "Bob Builder",
            vec![
                gd(2, Field::Name, "Bob Builder", 0.85, 0x201),
                gd(2, Field::Employer, "Acme Corp", 0.85, 0x202),
                gd(2, Field::Skill, "engineering", 0.85, 0x203),
            ],
        ),
    )
    .await
    .unwrap();
    svc.reindex_person(
        tenant(),
        &view(
            3,
            "Carol Danvers",
            vec![
                gd(3, Field::Name, "Carol Danvers", 0.90, 0x301),
                gd(3, Field::Employer, "Globex", 0.90, 0x302),
            ],
        ),
    )
    .await
    .unwrap();
}

fn acme_query() -> SearchQuery {
    SearchQuery {
        tenant_id: tenant(),
        text: None,
        semantic: None,
        facets: FacetFilter {
            employer: vec![domain::normalize_facet("Acme Corp")],
            ..Default::default()
        },
        mode: SearchMode::Facet,
        limit: Limit::new(50).unwrap(),
    }
}

#[tokio::test]
async fn ada_search_dev_golden() {
    let index = Arc::new(InMemorySearchIndex::new());
    let svc = service(
        index,
        Arc::new(InMemoryAccessLog::new()),
        ProfileGate::dev(),
    );
    reindex_cohort(&svc).await;
    let res = svc
        .search(&Actor::new("recruiter"), acme_query())
        .await
        .unwrap();
    // Ada (0.95) ranks above Bob (0.85); Carol excluded (not Acme). vector_rank null throughout.
    assert_eq!(res.hits.len(), 2);
    assert_eq!(res.hits[0].canonical_person_id, person(1));
    assert!(
        res.hits.iter().all(|h| h.vector_rank.is_none()),
        "no ANN rank in a facet golden"
    );
    insta::assert_json_snapshot!("ada_search@dev", res);
}

#[tokio::test]
async fn ada_search_compliant_golden() {
    let index = Arc::new(InMemorySearchIndex::new());
    let svc = service(
        index,
        Arc::new(InMemoryAccessLog::new()),
        ProfileGate::compliant(),
    );
    reindex_cohort(&svc).await;
    let res = svc
        .search(&Actor::new("recruiter"), acme_query())
        .await
        .unwrap();
    // Same rank order as dev; Ada's flagged 'religion' skill masked.
    assert_eq!(res.hits[0].canonical_person_id, person(1));
    let ada_skills = res.hits[0].matched_facets.get(&domain::FacetKind::Skill);
    assert!(
        ada_skills.is_none_or(|s| !s.iter().any(|v| v.as_str().contains("religion"))),
        "compliant masks the flagged facet"
    );
    insta::assert_json_snapshot!("ada_search@compliant", res);
}
