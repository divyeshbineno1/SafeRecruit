//! The shared `SearchIndex` contract — run against BOTH `InMemorySearchIndex` AND (slice B) the real
//! `PostgresFtsIndex`/`TantivyIndex`, so the fakes cannot drift. Encodes the phase invariants: an
//! upserted doc is lexically retrievable, a facet filter selects only matching docs, TENANT
//! ISOLATION holds (tenant-A upsert invisible to tenant-B), hydration carries Provenance + Confidence
//! (the recording seams), staleness is observable, and an empty result is an explicit empty Vec.

use application::{DocFacet, LexicalQuery, SearchDocument, SearchIndex};
use domain::{
    CanonicalPersonId, Confidence, DisplayName, FacetFilter, FacetKind, Limit, PersonId,
    Sha256Digest, TenantId, Timestamp, normalize_facet,
};
use uuid::Uuid;

use crate::sample_provenance;

fn person(n: u128) -> CanonicalPersonId {
    CanonicalPersonId(PersonId(Uuid::from_u128(n)))
}

fn ts() -> Timestamp {
    Timestamp::new(time::macros::datetime!(2020-01-01 0:00 UTC))
}

fn facet(kind: FacetKind, display: &str) -> DocFacet {
    DocFacet {
        kind,
        value: normalize_facet(display),
        display: display.to_string(),
        confidence: Confidence::clamp(0.9),
        assertion_id: domain::AssertionId(Uuid::from_u128(0xA55E)),
        provenance: sample_provenance(),
        redaction_flag: false,
    }
}

fn doc(
    tenant: TenantId,
    id: CanonicalPersonId,
    name: &str,
    body: &str,
    facets: Vec<DocFacet>,
) -> SearchDocument {
    SearchDocument {
        tenant_id: tenant,
        canonical_person_id: id,
        display: Some(DisplayName(name.to_string())),
        body_text: body.to_string(),
        facets,
        golden_fingerprint: Sha256Digest::from_bytes([0x11; 32]),
        lang: "simple".to_string(),
        built_at: ts(),
    }
}

fn lexical(text: &str) -> LexicalQuery {
    LexicalQuery {
        text: Some(domain::QueryText::new(text).unwrap()),
        facets: FacetFilter::default(),
    }
}

/// Exercise a fresh, empty `SearchIndex` through the phase invariants.
pub async fn search_index_contract(index: &dyn SearchIndex) {
    let a = TenantId(Uuid::from_u128(0xA));
    let b = TenantId(Uuid::from_u128(0xB));
    let ada = person(1);
    let bob = person(2);
    let limit = Limit::new(50).unwrap();

    // Empty index -> explicit empty, not an error.
    assert!(
        index
            .lexical_search(a, &lexical("ada"), limit)
            .await
            .unwrap()
            .is_empty(),
        "empty index returns an explicit empty Vec"
    );

    index
        .upsert_document(&doc(
            a,
            ada,
            "Ada Lovelace",
            "ada lovelace mathematician analytical engine",
            vec![
                facet(FacetKind::Employer, "Acme"),
                facet(FacetKind::Skill, "mathematics"),
            ],
        ))
        .await
        .unwrap();
    index
        .upsert_document(&doc(
            a,
            bob,
            "Bob",
            "bob builder",
            vec![facet(FacetKind::Employer, "Globex")],
        ))
        .await
        .unwrap();

    // --- lexical roundtrip ---
    let hits = index
        .lexical_search(a, &lexical("mathematician"), limit)
        .await
        .unwrap();
    assert!(
        hits.iter().any(|h| h.id == ada),
        "upserted doc is lexically retrievable"
    );
    assert!(
        !hits.iter().any(|h| h.id == bob),
        "non-matching doc excluded"
    );
    assert!(hits[0].rank == 1, "ranks are 1-based");

    // --- facet filter: who worked at Acme ---
    let acme = FacetFilter {
        employer: vec![normalize_facet("acme")],
        ..Default::default()
    };
    let cand = index.facet_filter(a, &acme, limit).await.unwrap();
    assert_eq!(cand, vec![ada], "facet filter returns only the Acme doc");

    // --- facet_counts ---
    let counts = index
        .facet_counts(
            a,
            &LexicalQuery {
                text: None,
                facets: FacetFilter::default(),
            },
        )
        .await
        .unwrap();
    let emp = &counts[&FacetKind::Employer];
    assert_eq!(emp[&normalize_facet("Acme")], 1);
    assert_eq!(emp[&normalize_facet("Globex")], 1);

    // --- hydrate carries provenance + confidence (recording seam) ---
    let rows = index.hydrate_hits(a, &[ada]).await.unwrap();
    let row = &rows[&ada];
    assert!(!row.provenance.is_empty(), "provenance populated");
    assert!(row.confidence.value() > 0.0, "confidence populated");
    assert_eq!(row.display.as_ref().unwrap().as_str(), "Ada Lovelace");

    // --- tenant isolation: tenant B sees nothing of tenant A ---
    assert!(
        index
            .lexical_search(b, &lexical("mathematician"), limit)
            .await
            .unwrap()
            .is_empty(),
        "tenant B lexical empty"
    );
    assert!(
        index
            .facet_filter(b, &acme, limit)
            .await
            .unwrap()
            .is_empty(),
        "tenant B facet empty"
    );
    assert!(
        index.hydrate_hits(b, &[ada]).await.unwrap().is_empty(),
        "tenant B hydrate empty"
    );

    // --- mark_stale is observable ---
    index.mark_stale(a, ada).await.unwrap();
    let rows = index.hydrate_hits(a, &[ada]).await.unwrap();
    assert!(
        rows[&ada].is_stale,
        "stale flag observable after mark_stale"
    );
    // still retrievable (stale != gone).
    assert!(
        index
            .lexical_search(a, &lexical("mathematician"), limit)
            .await
            .unwrap()
            .iter()
            .any(|h| h.id == ada)
    );

    // --- index_state reflects the golden fingerprint ---
    let state = index.index_state(a, ada).await.unwrap().expect("indexed");
    assert_eq!(
        state.golden_fingerprint,
        Sha256Digest::from_bytes([0x11; 32])
    );
}
