//! The BrowserConnector logic, tested WITHOUT a browser binary via a fake RenderSession: it captures
//! a rendered page into the SAME RawStore/full_text/structured_meta pipeline (method=BrowserRender),
//! and robots/rate are enforced (the browser is not a politeness bypass). The real ChromiumSession
//! is compile-checked under `--features js-render`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use application::{RawStore, SourceConnector};
use async_trait::async_trait;
use domain::{
    CaptureMethod, DatumValue, FetchContext, FetchOutcome, FetchTarget, FetchUnavailableReason,
    Field, PolitenessDecision, ScanId, TenantId,
};
use out_connectors::{
    AcquisitionConfig, BrowserConnector, RenderError, RenderSession, RenderedPage,
};
use testkit::{InMemoryRawStore, SeqIdGenerator, TestClock};
use time::macros::datetime;
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SPA_HTML: &str = r#"<html><head>
  <script type="application/ld+json">
  {"@type":"Person","name":"Ada Lovelace","jobTitle":"Mathematician"}
  </script></head>
 <body><article><h1>Ada Lovelace</h1><p>Rendered by the headless browser after the SPA hydrated its
 content client-side, which a plain HTTP fetch would have missed entirely.</p></article></body></html>"#;

/// A fake render session: returns fixed HTML, counting how many times it was invoked.
struct FakeSession {
    html: String,
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl RenderSession for FakeSession {
    async fn render(&self, url: &str) -> Result<RenderedPage, RenderError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(RenderedPage {
            html: self.html.clone(),
            final_url: url.to_string(),
            status: 200,
        })
    }
}

fn ctx(politeness: PolitenessDecision) -> FetchContext {
    FetchContext {
        tenant_id: TenantId(Uuid::from_u128(0xA)),
        scan_id: ScanId(Uuid::from_u128(0x5)),
        clock: Arc::new(TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC))),
        ids: Arc::new(SeqIdGenerator::starting_at(1_577_836_800_000, 0)),
        politeness,
    }
}

fn config(searxng_url: String) -> AcquisitionConfig {
    AcquisitionConfig {
        searxng_url,
        rate_per_host: 1000,
        ..AcquisitionConfig::default()
    }
}

#[tokio::test]
async fn browser_connector_captures_rendered_dom_with_browser_render_method() {
    // dev-relaxed politeness -> robots skipped -> no HTTP; the fake render supplies the DOM.
    let store: Arc<dyn RawStore> = Arc::new(InMemoryRawStore::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let session = FakeSession {
        html: SPA_HTML.to_string(),
        calls: calls.clone(),
    };
    let conn = BrowserConnector::new(
        session,
        config("http://searxng.invalid".into()),
        store.clone(),
    )
    .expect("connector");
    assert_eq!(conn.source(), domain::SourceKind::JsRender);

    let target = FetchTarget {
        url: "https://spa.test/ada".into(),
        identity: None,
    };
    match conn
        .fetch(&target, &ctx(PolitenessDecision::relaxed()))
        .await
        .unwrap()
    {
        FetchOutcome::Captured(cap) => {
            assert_eq!(calls.load(Ordering::SeqCst), 1, "rendered exactly once");
            // Same pipeline as HTTP, but method = BrowserRender + content-addressed into the store.
            assert_eq!(cap.provenance.method, CaptureMethod::BrowserRender);
            assert!(
                store.has(&cap.raw.sha256).await.unwrap(),
                "rendered DOM stored"
            );
            assert!(
                cap.datums.iter().any(|d| d.field == Field::Name
                    && d.value == DatumValue::Text("Ada Lovelace".into()))
            );
        }
        other => panic!("expected capture, got {other:?}"),
    }
}

#[tokio::test]
async fn browser_connector_enforces_robots_and_does_not_render() {
    // Under STRICT politeness, robots must block BEFORE the browser renders (not a bypass).
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/robots.txt"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw("User-agent: *\nDisallow: /ada\n", "text/plain"),
        )
        .mount(&server)
        .await;

    let store: Arc<dyn RawStore> = Arc::new(InMemoryRawStore::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let session = FakeSession {
        html: SPA_HTML.to_string(),
        calls: calls.clone(),
    };
    let conn = BrowserConnector::new(session, config(server.uri()), store).expect("connector");

    let target = FetchTarget {
        url: format!("{}/ada", server.uri()),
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
            assert_eq!(
                calls.load(Ordering::SeqCst),
                0,
                "browser must NOT render a robots-blocked page"
            );
        }
        other => panic!("expected robots Unavailable, got {other:?}"),
    }
}
