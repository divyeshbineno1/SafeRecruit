//! P5 SearchService behaviors (offline, fake-driven): dual-profile redaction (dev keeps a flagged
//! facet, compliant masks it + logs a withhold entry, recording seams ON in both), explicit degrade
//! when the embedder is unavailable, no-silent-truncation, one 'search' audit entry per query, and
//! the idempotent rebuild-on-golden-change seam.

use std::sync::Arc;

use application::ports::person_graph::GoldenDatum;
use application::{
    AccessLog, Actor, DocFacet, Embedder, GoldenPersonView, ProfileGate, ReindexOutcome,
    SearchDocument, SearchIndex, SearchService,
};
use domain::search::SearchQuery;
use domain::value::datum::{DatumValue, Field};
use domain::{
    CanonicalPersonId, Confidence, DegradedReason, DisplayName, EfSearch, FacetFilter, FacetKind,
    Limit, PersonId, QueryText, RrfK, SearchMode, Sha256Digest, SubjectRef, TenantId, Timestamp,
};
use testkit::{
    DatumBuilder, FailingEmbedder, FakeEmbedder, InMemoryAccessLog, InMemorySearchIndex, TestClock,
    sample_provenance,
};
use time::macros::datetime;
use uuid::Uuid;

fn tenant() -> TenantId {
    TenantId(Uuid::from_u128(0xA))
}
fn person(n: u128) -> CanonicalPersonId {
    CanonicalPersonId(PersonId(Uuid::from_u128(n)))
}

fn service(
    index: Arc<InMemorySearchIndex>,
    embedder: Arc<dyn Embedder>,
    gate: ProfileGate,
    log: Arc<InMemoryAccessLog>,
) -> SearchService {
    SearchService::new(
        index,
        embedder,
        Arc::new(gate),
        log,
        Arc::new(TestClock::fixed(datetime!(2020-01-01 0:00 UTC))),
        RrfK::default(),
        EfSearch::default(),
    )
}

fn facet(kind: FacetKind, display: &str, flagged: bool) -> DocFacet {
    DocFacet {
        kind,
        value: domain::normalize_facet(display),
        display: display.to_string(),
        confidence: Confidence::clamp(0.9),
        assertion_id: domain::AssertionId(Uuid::from_u128(0xA5)),
        provenance: sample_provenance(),
        redaction_flag: flagged,
    }
}

fn doc(id: CanonicalPersonId, name: &str, body: &str, facets: Vec<DocFacet>) -> SearchDocument {
    SearchDocument {
        tenant_id: tenant(),
        canonical_person_id: id,
        display: Some(DisplayName(name.to_string())),
        body_text: body.to_string(),
        facets,
        golden_fingerprint: Sha256Digest::from_bytes([0x22; 32]),
        lang: "simple".to_string(),
        built_at: Timestamp::new(datetime!(2020-01-01 0:00 UTC)),
    }
}

fn query(text: &str, mode: SearchMode) -> SearchQuery {
    SearchQuery {
        tenant_id: tenant(),
        text: Some(QueryText::new(text).unwrap()),
        semantic: None,
        facets: FacetFilter::default(),
        mode,
        limit: Limit::new(50).unwrap(),
    }
}

async fn withhold_and_search_counts(log: &InMemoryAccessLog) -> (usize, usize) {
    let entries = log
        .query(tenant(), application::AccessFilter::default())
        .await
        .unwrap();
    (
        entries
            .iter()
            .filter(|e| e.action == application::AccessAction::Withhold)
            .count(),
        entries
            .iter()
            .filter(|e| e.action == application::AccessAction::Search)
            .count(),
    )
}

#[tokio::test]
async fn compliant_masks_flagged_facet_dev_keeps_it_both_audit() {
    let index = Arc::new(InMemorySearchIndex::new());
    let ada = person(1);
    index
        .upsert_document(&doc(
            ada,
            "Ada",
            "ada mathematician",
            vec![
                facet(FacetKind::Employer, "Acme", false),
                facet(FacetKind::Skill, "religion studies", true), // redaction-flagged
            ],
        ))
        .await
        .unwrap();

    // --- dev keeps the flagged facet; no withhold; one search audit entry; recording seams ON ---
    let dev_log = Arc::new(InMemoryAccessLog::new());
    let dev = service(
        index.clone(),
        Arc::new(FakeEmbedder::new()),
        ProfileGate::dev(),
        dev_log.clone(),
    );
    let res = dev
        .search(
            &Actor::new("recruiter"),
            query("mathematician", SearchMode::Lexical),
        )
        .await
        .unwrap();
    assert_eq!(res.hits.len(), 1);
    assert!(
        res.hits[0].matched_facets.contains_key(&FacetKind::Skill),
        "dev keeps the flagged facet"
    );
    assert!(
        !res.hits[0].provenance.is_empty(),
        "provenance seam ON (dev)"
    );
    assert!(
        res.hits[0].confidence.value() > 0.0,
        "confidence seam ON (dev)"
    );
    let (withholds, searches) = withhold_and_search_counts(&dev_log).await;
    assert_eq!(
        (withholds, searches),
        (0, 1),
        "dev: no withhold, one search audit"
    );

    // --- compliant masks the flagged facet + logs a withhold; keeps the unflagged one ---
    let comp_log = Arc::new(InMemoryAccessLog::new());
    let comp = service(
        index.clone(),
        Arc::new(FakeEmbedder::new()),
        ProfileGate::compliant(),
        comp_log.clone(),
    );
    let res = comp
        .search(
            &Actor::new("recruiter"),
            query("mathematician", SearchMode::Lexical),
        )
        .await
        .unwrap();
    assert!(
        !res.hits[0].matched_facets.contains_key(&FacetKind::Skill),
        "compliant masks the flagged facet"
    );
    assert!(
        res.hits[0]
            .matched_facets
            .contains_key(&FacetKind::Employer),
        "unflagged facet kept"
    );
    assert!(
        !res.hits[0].provenance.is_empty(),
        "provenance seam ON (compliant)"
    );
    let (withholds, searches) = withhold_and_search_counts(&comp_log).await;
    assert_eq!(
        (withholds, searches),
        (1, 1),
        "compliant: one withhold + one search audit"
    );
}

#[tokio::test]
async fn hybrid_degrades_explicitly_when_embedder_unavailable() {
    let index = Arc::new(InMemorySearchIndex::new());
    index
        .upsert_document(&doc(
            person(1),
            "Ada",
            "ada mathematician",
            vec![facet(FacetKind::Skill, "math", false)],
        ))
        .await
        .unwrap();
    let svc = service(
        index,
        Arc::new(FailingEmbedder),
        ProfileGate::dev(),
        Arc::new(InMemoryAccessLog::new()),
    );
    let mut q = query("mathematician", SearchMode::Hybrid);
    q.semantic = Some(QueryText::new("mathematician").unwrap());
    let res = svc.search(&Actor::new("r"), q).await.unwrap();
    assert_eq!(
        res.degraded,
        Some(DegradedReason::EmbedderUnavailable),
        "explicit degrade, never silent"
    );
    assert!(!res.hits.is_empty(), "still returns lexical hits");
}

#[tokio::test]
async fn truncation_is_flagged_never_silent() {
    let index = Arc::new(InMemorySearchIndex::new());
    for i in 1..=3 {
        index
            .upsert_document(&doc(person(i), "P", "shared mathematician token", vec![]))
            .await
            .unwrap();
    }
    let svc = service(
        index,
        Arc::new(FakeEmbedder::new()),
        ProfileGate::dev(),
        Arc::new(InMemoryAccessLog::new()),
    );
    let mut q = query("mathematician", SearchMode::Lexical);
    q.limit = Limit::new(1).unwrap();
    let res = svc.search(&Actor::new("r"), q).await.unwrap();
    assert!(res.truncated, "more candidates than the limit -> truncated");
    assert_eq!(res.returned, 1);
}

fn golden_datum(person_id: u128, field: Field, value: &str, seq: u128) -> GoldenDatum {
    let p = PersonId(Uuid::from_u128(person_id));
    let datum = DatumBuilder::new(
        domain::DatumId(Uuid::from_u128(seq)),
        tenant(),
        SubjectRef::Person(p),
        field,
    )
    .value(DatumValue::Text(value.to_string()))
    .build();
    GoldenDatum {
        canonical: p,
        datum,
    }
}

#[tokio::test]
async fn reindex_is_idempotent_and_skips_reembed_on_unchanged_golden() {
    let index = Arc::new(InMemorySearchIndex::new());
    let svc = service(
        index.clone(),
        Arc::new(FakeEmbedder::new()),
        ProfileGate::dev(),
        Arc::new(InMemoryAccessLog::new()),
    );
    let view = GoldenPersonView {
        canonical_person_id: person(1),
        display: Some(DisplayName("Ada".to_string())),
        golden: vec![
            golden_datum(1, Field::Name, "Ada Lovelace", 0x10),
            golden_datum(1, Field::Employer, "Analytical Engine Co", 0x11),
        ],
    };
    assert_eq!(
        svc.reindex_person(tenant(), &view).await.unwrap(),
        ReindexOutcome::RebuiltWithReembed
    );
    // Same golden -> Unchanged (no redundant embed).
    assert_eq!(
        svc.reindex_person(tenant(), &view).await.unwrap(),
        ReindexOutcome::Unchanged
    );
    // The person is now findable under the new employer facet.
    let facets = FacetFilter {
        employer: vec![domain::normalize_facet("Analytical Engine Co")],
        ..Default::default()
    };
    let cand = index
        .facet_filter(tenant(), &facets, Limit::new(10).unwrap())
        .await
        .unwrap();
    assert_eq!(cand, vec![person(1)]);
}

#[tokio::test]
async fn compliant_drops_a_fully_redacted_facet_kind_from_counts() {
    // A person whose ONLY skill facet is flagged (employer is not). Under Enforce the skill kind
    // becomes fully redacted and must be ABSENT from facet_counts (never a present-but-empty
    // `{skill:{}}`, which would itself confirm "a skill existed and was withheld"). dev keeps it.
    let index = Arc::new(InMemorySearchIndex::new());
    index
        .upsert_document(&doc(
            person(7),
            "P",
            "body",
            vec![
                facet(FacetKind::Employer, "Acme", false),
                facet(FacetKind::Skill, "religion studies", true),
            ],
        ))
        .await
        .unwrap();
    let q = SearchQuery {
        tenant_id: tenant(),
        text: None,
        semantic: None,
        facets: FacetFilter {
            employer: vec![domain::normalize_facet("Acme")],
            ..Default::default()
        },
        mode: SearchMode::Facet,
        limit: Limit::new(50).unwrap(),
    };

    let compliant = service(
        index.clone(),
        Arc::new(FakeEmbedder::new()),
        ProfileGate::compliant(),
        Arc::new(InMemoryAccessLog::new()),
    );
    let res = compliant.search(&Actor::new("r"), q.clone()).await.unwrap();
    assert!(
        !res.facet_counts.contains_key(&FacetKind::Skill),
        "fully-redacted skill kind is absent, not present-but-empty: {:?}",
        res.facet_counts
    );
    assert!(
        res.facet_counts.contains_key(&FacetKind::Employer),
        "the unflagged employer kind still reports counts"
    );

    let dev = service(
        index,
        Arc::new(FakeEmbedder::new()),
        ProfileGate::dev(),
        Arc::new(InMemoryAccessLog::new()),
    );
    let res = dev.search(&Actor::new("r"), q).await.unwrap();
    assert!(
        res.facet_counts
            .get(&FacetKind::Skill)
            .is_some_and(|m| !m.is_empty()),
        "dev keeps the flagged skill in the drill-down"
    );
}
