//! The headless P3 acquisition slice, end-to-end over cassettes: application::run_scan drives the
//! real PublicWebConnector + FsRawStore through discovery -> fetch and produces a ScanReport, with
//! zero live network. Proves the CLI `scan --sources public_web --format json` path (the CLI is a
//! thin wrapper around this same function).

use std::sync::Arc;
use std::time::Duration;

use application::{RawStore, SourceConnector, run_scan};
use domain::{
    DatumValue, DorkSpec, FetchContext, Field, Hints, PersonName, PolitenessDecision, ScanId,
    SearchQuery, TenantId,
};
use out_connectors::{AcquisitionConfig, PublicWebConnector};
use out_rawstore::FsRawStore;
use testkit::{SeqIdGenerator, TestClock};
use time::macros::datetime;
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const ADA_HTML: &str = r#"<html><head>
  <script type="application/ld+json">
  {"@type":"Person","name":"Ada Lovelace","jobTitle":"Mathematician",
   "worksFor":{"@type":"Organization","name":"Analytical Engine Co"},
   "alumniOf":{"name":"University of London"}}
  </script>
  <meta property="og:description" content="Pioneer of computing">
 </head><body><article><h1>Ada Lovelace</h1>
 <p>Augusta Ada King, Countess of Lovelace, was an English mathematician chiefly known for her work
 on Charles Babbage's proposed Analytical Engine, the first mechanical general-purpose computer.</p>
 </article></body></html>"#;

fn det_ctx(politeness: PolitenessDecision) -> FetchContext {
    FetchContext {
        tenant_id: TenantId(Uuid::from_u128(0xA)),
        scan_id: ScanId(Uuid::from_u128(0x5)),
        clock: Arc::new(TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC))),
        ids: Arc::new(SeqIdGenerator::starting_at(1_577_836_800_000, 0)),
        politeness,
    }
}

async fn mount_site(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw("User-agent: *\nAllow: /\n", "text/plain"),
        )
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "results": [{"url": format!("{}/ada", server.uri()), "title": "Ada Lovelace", "score": 3.0}]
        })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/ada"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(ADA_HTML, "text/html; charset=utf-8"))
        .mount(server)
        .await;
}

fn connectors(store: Arc<dyn RawStore>, searxng_url: String) -> Vec<Arc<dyn SourceConnector>> {
    let cfg = AcquisitionConfig {
        searxng_url,
        rate_per_host: 1000,
        timeout: Duration::from_secs(3),
        ..AcquisitionConfig::default()
    };
    vec![Arc::new(PublicWebConnector::new(cfg, store).unwrap())]
}

#[tokio::test]
async fn ada_public_web_scan_dev_produces_datums_with_provenance() {
    let server = MockServer::start().await;
    mount_site(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn RawStore> =
        Arc::new(FsRawStore::new(dir.path(), domain::PolicyProfile::Dev).unwrap());
    let conns = connectors(store.clone(), server.uri());
    let query = SearchQuery {
        name: PersonName::new("Ada Lovelace").unwrap(),
        hints: Hints::default(),
        dork: DorkSpec::default(),
        page: 1,
    };
    let report = run_scan(&conns, &query, &det_ctx(PolitenessDecision::relaxed()), 5)
        .await
        .expect("scan");

    // Discovery + capture happened, absence list empty.
    assert_eq!(report.name, "Ada Lovelace");
    assert_eq!(report.candidates.len(), 1);
    assert_eq!(report.captures.len(), 1);
    assert!(report.unavailable.is_empty());
    assert_eq!(report.stopped, "completed");

    let cap = &report.captures[0];
    // The extracted datums include the JSON-LD Person fields, each with provenance + confidence.
    let name = cap
        .datums
        .iter()
        .find(|d| d.field == Field::Name)
        .expect("name datum");
    assert_eq!(name.value, DatumValue::Text("Ada Lovelace".into()));
    assert_eq!(
        name.provenance.method,
        domain::CaptureMethod::PublicWebFetch
    );
    assert_eq!(name.provenance.raw_sha256, Some(cap.raw_sha256));
    assert!(cap.datums.iter().any(|d| d.field == Field::Title
        && d.value == DatumValue::Text("Mathematician".into())));
    assert!(cap.datums.iter().any(|d| d.field == Field::Employer
        && d.value == DatumValue::Text("Analytical Engine Co".into())));

    // The raw blob + full_text were persisted (content-addressed).
    assert!(store.has(&cap.raw_sha256).await.unwrap(), "raw persisted");
    assert!(
        store.full_text(&cap.raw_sha256).await.unwrap().is_some(),
        "full_text persisted"
    );

    // Re-running the parse over the SAME stored blob is byte-identical (determinism).
    let report2 = run_scan(&conns, &query, &det_ctx(PolitenessDecision::relaxed()), 5)
        .await
        .expect("scan2");
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        serde_json::to_value(&report2).unwrap(),
        "re-parse is deterministic"
    );
}

#[tokio::test]
async fn scan_records_unavailable_under_compliant_robots_block() {
    let server = MockServer::start().await;
    // robots disallows /ada; search still returns it as a candidate.
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw("User-agent: *\nDisallow: /ada\n", "text/plain"),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "results": [{"url": format!("{}/ada", server.uri()), "title": "Ada", "score": 1.0}]
        })))
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn RawStore> =
        Arc::new(FsRawStore::new(dir.path(), domain::PolicyProfile::Compliant).unwrap());
    let conns = connectors(store, server.uri());
    let query = SearchQuery {
        name: PersonName::new("Ada").unwrap(),
        hints: Hints::default(),
        dork: DorkSpec::default(),
        page: 1,
    };
    // STRICT politeness (compliant): the candidate is robots-blocked -> recorded as unavailable.
    let report = run_scan(&conns, &query, &det_ctx(PolitenessDecision::strict()), 5)
        .await
        .expect("scan");
    assert!(report.captures.is_empty());
    assert_eq!(
        report.unavailable.len(),
        1,
        "absence recorded, never dropped"
    );
    assert!(matches!(
        report.unavailable[0].reason,
        domain::FetchUnavailableReason::RobotsDisallowed { .. }
    ));
    // Recording seam populated even on absence.
    assert_eq!(
        report.unavailable[0].provenance.method,
        domain::CaptureMethod::PublicWebFetch
    );
}
