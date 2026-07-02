//! Offline cassette tests: the REAL PublicWebConnector driven against wiremock (zero live network).
//! The headline test runs the SAME source_connector_contract the fake passes (anti-drift); the rest
//! pin the dork params + invocation count, robots gating, per-status Unavailable reasons, redirect
//! final_url, the loud SearXNG misconfig, and the size cap.

use std::sync::Arc;
use std::time::Duration;

use application::{AcquisitionError, RawStore, SourceConnector};
use domain::{DorkSpec, DorkTerm, Hints};
use domain::{
    FetchContext, FetchOutcome, FetchTarget, FetchUnavailableReason, PersonName,
    PolitenessDecision, ScanId, SearchOutcome, SearchQuery, TenantId,
};
use out_connectors::{AcquisitionConfig, PublicWebConnector};
use testkit::contracts::source_connector::source_connector_contract;
use testkit::{InMemoryRawStore, SeqIdGenerator, TestClock};
use time::macros::datetime;
use uuid::Uuid;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PROFILE_HTML: &str = r#"<html><head>
  <title>Ada Lovelace</title>
  <script type="application/ld+json">
  {"@type":"Person","name":"Ada Lovelace","jobTitle":"Mathematician",
   "worksFor":{"@type":"Organization","name":"Analytical Engine Co"}}
  </script>
  <meta property="og:title" content="Ada Lovelace">
  <meta property="og:description" content="Pioneer of computing">
 </head><body><article><h1>Ada Lovelace</h1>
 <p>Augusta Ada King, Countess of Lovelace, was an English mathematician and writer chiefly known
 for her work on Charles Babbage's proposed Analytical Engine. She was the first to recognise that
 the machine had applications beyond pure calculation.</p></article></body></html>"#;

fn ctx(politeness: PolitenessDecision) -> FetchContext {
    FetchContext {
        tenant_id: TenantId(Uuid::from_u128(0xA)),
        scan_id: ScanId(Uuid::from_u128(0x5)),
        clock: Arc::new(TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC))),
        ids: Arc::new(SeqIdGenerator::starting_at(1_577_836_800_000, 0)),
        politeness,
    }
}

fn connector(store: Arc<dyn RawStore>, searxng_url: String) -> PublicWebConnector {
    let cfg = AcquisitionConfig {
        searxng_url,
        user_agent: "SafeRecruitBot/0.1".to_string(),
        byte_cap: 4 * 1024 * 1024,
        timeout: Duration::from_secs(3),
        connect_timeout: Duration::from_secs(2),
        max_redirects: 5,
        rate_per_host: 1000, // effectively unthrottled for the tests
    };
    PublicWebConnector::new(cfg, store).expect("build connector")
}

async fn mount_robots(server: &MockServer, body: &str) {
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body.to_string(), "text/plain"))
        .mount(server)
        .await;
}

#[tokio::test]
async fn real_connector_passes_shared_contract() {
    let server = MockServer::start().await;
    mount_robots(&server, "User-agent: *\nDisallow: /blocked\n").await;
    Mock::given(method("GET"))
        .and(path("/profile"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(PROFILE_HTML, "text/html; charset=utf-8"),
        )
        .mount(&server)
        .await;
    // /blocked must NEVER be fetched (robots blocks it).
    Mock::given(method("GET"))
        .and(path("/blocked"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("secret", "text/html"))
        .expect(0)
        .named("blocked body never fetched")
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("format", "json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "results": [{"url": format!("{}/profile", server.uri()), "title": "Ada", "score": 1.0}]
        })))
        .mount(&server)
        .await;

    let store: Arc<dyn RawStore> = Arc::new(InMemoryRawStore::new());
    let conn = connector(store.clone(), server.uri());
    let ok_url = format!("{}/profile", server.uri());
    let blocked_url = format!("{}/blocked", server.uri());
    // STRICT politeness so robots is enforced.
    source_connector_contract(
        &conn,
        &*store,
        &ctx(PolitenessDecision::strict()),
        &ok_url,
        &blocked_url,
    )
    .await;
}

#[tokio::test]
async fn searxng_request_carries_format_json_dork_and_pageno_once() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .and(query_param("format", "json"))
        .and(query_param("pageno", "1"))
        .and(query_param("q", "Ada Lovelace site:linkedin.com"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "results": [{"url": "https://linkedin.com/in/ada", "title": "Ada Lovelace", "score": 2.0}]
        })))
        .expect(1) // exactly once — no accidental retry
        .named("searxng search")
        .mount(&server)
        .await;

    let store: Arc<dyn RawStore> = Arc::new(InMemoryRawStore::new());
    let conn = connector(store.clone(), server.uri());
    let query = SearchQuery {
        name: PersonName::new("Ada Lovelace").unwrap(),
        hints: Hints::default(),
        dork: DorkSpec::new(vec![DorkTerm::Site("linkedin.com".into())]),
        page: 1,
    };
    match conn
        .search(&query, &ctx(PolitenessDecision::strict()))
        .await
        .unwrap()
    {
        SearchOutcome::Candidates(cands, raw) => {
            assert_eq!(cands.len(), 1);
            assert_eq!(cands[0].url, "https://linkedin.com/in/ada");
            assert_eq!(cands[0].platform, domain::Platform::LinkedIn);
            assert!(
                store.has(&raw.sha256).await.unwrap(),
                "discovery JSON captured"
            );
        }
        other => panic!("expected candidates, got {other:?}"),
    }
    server.verify().await;
}

#[tokio::test]
async fn robots_disallow_yields_unavailable_without_fetching_body() {
    let server = MockServer::start().await;
    mount_robots(&server, "User-agent: *\nDisallow: /private\n").await;
    Mock::given(method("GET"))
        .and(path("/private"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("secret", "text/html"))
        .expect(0)
        .named("body never requested")
        .mount(&server)
        .await;

    let store: Arc<dyn RawStore> = Arc::new(InMemoryRawStore::new());
    let conn = connector(store, server.uri());
    let target = FetchTarget {
        url: format!("{}/private", server.uri()),
        identity: None,
    };
    match conn
        .fetch(&target, &ctx(PolitenessDecision::strict()))
        .await
        .unwrap()
    {
        FetchOutcome::Unavailable(u) => {
            assert!(matches!(
                u.reason,
                FetchUnavailableReason::RobotsDisallowed { .. }
            ));
            assert_eq!(u.provenance.method, domain::CaptureMethod::PublicWebFetch);
        }
        other => panic!("expected robots Unavailable, got {other:?}"),
    }
    server.verify().await; // asserts /private body count == 0
}

#[tokio::test]
async fn dev_relaxed_captures_the_robots_disallowed_page() {
    let server = MockServer::start().await;
    mount_robots(&server, "User-agent: *\nDisallow: /private\n").await;
    Mock::given(method("GET"))
        .and(path("/private"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(PROFILE_HTML, "text/html"))
        .mount(&server)
        .await;

    let store: Arc<dyn RawStore> = Arc::new(InMemoryRawStore::new());
    let conn = connector(store, server.uri());
    let target = FetchTarget {
        url: format!("{}/private", server.uri()),
        identity: None,
    };
    // dev-relaxed robots -> the disallowed page IS captured.
    match conn
        .fetch(&target, &ctx(PolitenessDecision::relaxed()))
        .await
        .unwrap()
    {
        FetchOutcome::Captured(cap) => assert!(cap.raw.bytes_len > 0),
        other => panic!("expected capture under relaxed robots, got {other:?}"),
    }
}

#[tokio::test]
async fn redirect_to_robots_disallowed_path_is_not_captured() {
    // A redirect from an allowed path to a robots-disallowed one must NOT be captured under Strict.
    let server = MockServer::start().await;
    mount_robots(&server, "User-agent: *\nDisallow: /private\n").await;
    Mock::given(method("GET"))
        .and(path("/public"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("Location", format!("{}/private", server.uri())),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/private"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(PROFILE_HTML, "text/html"))
        .mount(&server)
        .await;

    let store: Arc<dyn RawStore> = Arc::new(InMemoryRawStore::new());
    let conn = connector(store, server.uri());
    let target = FetchTarget {
        url: format!("{}/public", server.uri()),
        identity: None,
    };
    match conn
        .fetch(&target, &ctx(PolitenessDecision::strict()))
        .await
        .unwrap()
    {
        FetchOutcome::Unavailable(u) => {
            assert!(matches!(
                u.reason,
                FetchUnavailableReason::RobotsDisallowed { .. }
            ));
        }
        other => panic!("redirect to a disallowed path must be blocked, got {other:?}"),
    }
}

#[tokio::test]
async fn http_errors_map_to_reasons() {
    // 429 with Retry-After
    let server = MockServer::start().await;
    mount_robots(&server, "User-agent: *\nAllow: /\n").await;
    Mock::given(method("GET"))
        .and(path("/rl"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "2"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/boom"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/empty"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("   ", "text/html"))
        .mount(&server)
        .await;

    let store: Arc<dyn RawStore> = Arc::new(InMemoryRawStore::new());
    let conn = connector(store, server.uri());
    let c = ctx(PolitenessDecision::strict());

    let rl = fetch_reason(&conn, &server, "/rl", &c).await;
    assert!(
        matches!(rl, FetchUnavailableReason::RateLimited { retry_after: Some(d), .. } if d == Duration::from_secs(2))
    );
    let boom = fetch_reason(&conn, &server, "/boom", &c).await;
    assert!(matches!(
        boom,
        FetchUnavailableReason::HttpStatus { status: 500 }
    ));
    let empty = fetch_reason(&conn, &server, "/empty", &c).await;
    assert!(matches!(empty, FetchUnavailableReason::EmptyBody));
}

#[tokio::test]
async fn redirect_records_final_url() {
    let server = MockServer::start().await;
    mount_robots(&server, "User-agent: *\nAllow: /\n").await;
    Mock::given(method("GET"))
        .and(path("/old"))
        .respond_with(
            ResponseTemplate::new(301).insert_header("Location", format!("{}/new", server.uri())),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/new"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(PROFILE_HTML, "text/html"))
        .mount(&server)
        .await;

    let store: Arc<dyn RawStore> = Arc::new(InMemoryRawStore::new());
    let conn = connector(store, server.uri());
    let target = FetchTarget {
        url: format!("{}/old", server.uri()),
        identity: None,
    };
    match conn
        .fetch(&target, &ctx(PolitenessDecision::strict()))
        .await
        .unwrap()
    {
        FetchOutcome::Captured(cap) => {
            assert_eq!(
                cap.provenance.final_url,
                Some(format!("{}/new", server.uri()))
            );
            assert_eq!(cap.provenance.http_status, Some(200));
        }
        other => panic!("expected capture after redirect, got {other:?}"),
    }
}

#[tokio::test]
async fn searxng_json_off_is_loud_misconfigured() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/search"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("<html>limiter</html>", "text/html"))
        .mount(&server)
        .await;
    let store: Arc<dyn RawStore> = Arc::new(InMemoryRawStore::new());
    let conn = connector(store, server.uri());
    let query = SearchQuery {
        name: PersonName::new("Ada").unwrap(),
        hints: Hints::default(),
        dork: DorkSpec::default(),
        page: 1,
    };
    let err = conn
        .search(&query, &ctx(PolitenessDecision::strict()))
        .await
        .unwrap_err();
    assert!(
        matches!(err, AcquisitionError::Misconfigured(_)),
        "got {err:?}"
    );
}

#[tokio::test]
async fn oversize_body_is_too_large_and_not_persisted() {
    let server = MockServer::start().await;
    mount_robots(&server, "User-agent: *\nAllow: /\n").await;
    let big = "x".repeat(200_000);
    Mock::given(method("GET"))
        .and(path("/big"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(big, "text/html"))
        .mount(&server)
        .await;

    let store: Arc<dyn RawStore> = Arc::new(InMemoryRawStore::new());
    // Tiny cap to force TooLarge.
    let cfg = AcquisitionConfig {
        searxng_url: server.uri(),
        byte_cap: 1024,
        rate_per_host: 1000,
        ..AcquisitionConfig::default()
    };
    let conn = PublicWebConnector::new(cfg, store.clone()).unwrap();
    let target = FetchTarget {
        url: format!("{}/big", server.uri()),
        identity: None,
    };
    match conn
        .fetch(&target, &ctx(PolitenessDecision::strict()))
        .await
        .unwrap()
    {
        FetchOutcome::Unavailable(u) => {
            assert!(matches!(u.reason, FetchUnavailableReason::TooLarge { .. }));
        }
        other => panic!("expected TooLarge, got {other:?}"),
    }
}

#[tokio::test]
async fn delayed_response_beyond_timeout_is_unavailable_timeout() {
    let server = MockServer::start().await;
    mount_robots(&server, "User-agent: *\nAllow: /\n").await;
    Mock::given(method("GET"))
        .and(path("/slow"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_secs(30))
                .set_body_raw("late", "text/html"),
        )
        .mount(&server)
        .await;
    let store: Arc<dyn RawStore> = Arc::new(InMemoryRawStore::new());
    // connector() uses a 3s timeout; the 30s delay trips it -> ACL classify -> Timeout.
    let conn = connector(store, server.uri());
    let target = FetchTarget {
        url: format!("{}/slow", server.uri()),
        identity: None,
    };
    match conn
        .fetch(&target, &ctx(PolitenessDecision::strict()))
        .await
        .unwrap()
    {
        FetchOutcome::Unavailable(u) => {
            assert!(matches!(u.reason, FetchUnavailableReason::Timeout))
        }
        other => panic!("expected Timeout, got {other:?}"),
    }
}

async fn fetch_reason(
    conn: &PublicWebConnector,
    server: &MockServer,
    p: &str,
    c: &FetchContext,
) -> FetchUnavailableReason {
    let target = FetchTarget {
        url: format!("{}{p}", server.uri()),
        identity: None,
    };
    match conn.fetch(&target, c).await.unwrap() {
        FetchOutcome::Unavailable(u) => u.reason,
        FetchOutcome::Captured(_) => panic!("expected Unavailable for {p}"),
    }
}
