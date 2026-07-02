//! `BrowserConnector` — the opt-in JS-render `SourceConnector`. It reuses the EXACT same politeness
//! (robots + per-host GCRA) + RawStore + full_text + structured_meta pipeline as the public-web
//! connector; only the page body comes from a headless browser render (CaptureMethod::BrowserRender)
//! instead of a reqwest GET. The browser is NOT a politeness bypass — robots/rate are enforced here
//! too, including a re-check on the post-navigation final URL.
//!
//! It is generic over a `RenderSession` so the connector logic is fully testable WITHOUT a browser
//! binary (a fake session in tests); the real chromiumoxide session, `ChromiumSession`, is compiled
//! only under the `js-render` feature (Chromium is expensive + the #1 anti-bot risk, so it is opt-in).

use std::sync::Arc;

use application::{AcquisitionError, RawStore, SourceConnector};
use async_trait::async_trait;
use domain::{
    FetchContext, FetchOutcome, FetchTarget, FetchUnavailableReason, RateMode, RobotsMode,
    SearchOutcome, SearchQuery, SourceKind, Unavailable,
};
use url::Url;

use crate::config::AcquisitionConfig;
use crate::connector::build_client;
use crate::mapping::absence_provenance;
use crate::pipeline;
use crate::politeness::{HostGovernor, RateDecision, RobotsCache};
use crate::searxng::SearxngClient;

/// A page rendered by a headless browser.
pub struct RenderedPage {
    /// The rendered DOM as serialized HTML.
    pub html: String,
    /// The final URL after any in-browser navigation/redirect.
    pub final_url: String,
    /// The HTTP status (browsers do not always expose this; `200` on success).
    pub status: u16,
}

/// A render failure, ACL-flattened so no chromiumoxide type crosses inward.
#[derive(Debug)]
pub enum RenderError {
    /// Navigation/DOM extraction failed.
    Navigation(String),
    /// The browser could not be launched/reconnected.
    Launch(String),
}

impl RenderError {
    fn detail(&self) -> String {
        match self {
            Self::Navigation(_) => "browser_navigation".to_string(),
            Self::Launch(_) => "browser_launch".to_string(),
        }
    }
}

/// A JS-render backend. Real chromiumoxide behind `js-render`; a fake in tests.
#[async_trait]
pub trait RenderSession: Send + Sync {
    /// Navigate to `url`, wait for the page to settle, and return the rendered DOM.
    async fn render(&self, url: &str) -> Result<RenderedPage, RenderError>;
}

/// The JS-render connector (generic over the session so CI tests it with a fake).
pub struct BrowserConnector<S: RenderSession> {
    session: S,
    store: Arc<dyn RawStore>,
    robots: RobotsCache,
    governor: HostGovernor,
    searxng: SearxngClient,
    searxng_base: String,
    user_agent: String,
}

impl<S: RenderSession> BrowserConnector<S> {
    /// Wire the connector over a render session + the shared politeness/store/discovery machinery.
    pub fn new(
        session: S,
        config: AcquisitionConfig,
        store: Arc<dyn RawStore>,
    ) -> Result<Self, AcquisitionError> {
        let client = build_client(&config)?;
        Ok(Self {
            session,
            store,
            robots: RobotsCache::new(client.clone(), config.user_agent.clone()),
            governor: HostGovernor::new(config.rate_per_host),
            searxng: SearxngClient::new(client, config.searxng_url.clone()),
            searxng_base: config.searxng_url,
            user_agent: config.user_agent,
        })
    }

    fn robots_blocked(&self, ctx: &FetchContext, url: &Url) -> FetchOutcome {
        let robots_url = texting_robots::get_robots_url(url.as_str()).unwrap_or_default();
        FetchOutcome::Unavailable(Unavailable {
            reason: FetchUnavailableReason::RobotsDisallowed {
                robots_url,
                matched_agent: self.user_agent.clone(),
            },
            provenance: absence_provenance(ctx.clock.now(), url.as_str()),
            retryable: false,
        })
    }
}

#[async_trait]
impl<S: RenderSession> SourceConnector for BrowserConnector<S> {
    fn source(&self) -> SourceKind {
        SourceKind::JsRender
    }

    async fn search(
        &self,
        query: &SearchQuery,
        ctx: &FetchContext,
    ) -> Result<SearchOutcome, AcquisitionError> {
        // Discovery is plain HTTP even for the browser connector.
        pipeline::discover(&self.searxng, &self.store, ctx, query, &self.searxng_base).await
    }

    async fn fetch(
        &self,
        target: &FetchTarget,
        ctx: &FetchContext,
    ) -> Result<FetchOutcome, AcquisitionError> {
        let url = Url::parse(&target.url)
            .map_err(|e| AcquisitionError::InvalidTarget(format!("unparseable url: {e}")))?;
        let host = url.host_str().unwrap_or_default().to_string();

        // robots + rate are enforced for the browser path too (not a bypass).
        if ctx.politeness.robots == RobotsMode::Strict && !self.robots.allowed(&url).await {
            return Ok(self.robots_blocked(ctx, &url));
        }
        if ctx.politeness.rate == RateMode::Strict
            && let RateDecision::Throttled(wait) = self.governor.check(&host)
        {
            return Ok(FetchOutcome::Unavailable(Unavailable {
                reason: FetchUnavailableReason::RateLimited {
                    host,
                    retry_after: Some(wait),
                },
                provenance: absence_provenance(ctx.clock.now(), &target.url),
                retryable: true,
            }));
        }

        let page = match self.session.render(&target.url).await {
            Ok(p) => p,
            Err(e) => {
                return Ok(FetchOutcome::Unavailable(Unavailable {
                    reason: FetchUnavailableReason::Transport { detail: e.detail() },
                    provenance: absence_provenance(ctx.clock.now(), &target.url),
                    retryable: true,
                }));
            }
        };

        // The browser may have navigated/redirected — re-check robots on the final URL under Strict.
        if ctx.politeness.robots == RobotsMode::Strict
            && let Ok(final_url) = Url::parse(&page.final_url)
            && final_url != url
            && !self.robots.allowed(&final_url).await
        {
            return Ok(self.robots_blocked(ctx, &final_url));
        }

        let capture = pipeline::build_capture(
            &self.store,
            ctx,
            SourceKind::JsRender,
            page.html.as_bytes(),
            &target.url,
            &page.final_url,
            page.status,
            Some("text/html".to_string()),
        )
        .await?;
        Ok(FetchOutcome::Captured(capture))
    }
}

#[cfg(feature = "js-render")]
pub use chromium::ChromiumSession;

#[cfg(feature = "js-render")]
mod chromium {
    use super::{RenderError, RenderSession, RenderedPage};
    use async_trait::async_trait;
    use chromiumoxide::{Browser, BrowserConfig};
    use futures::StreamExt;
    use tokio::sync::Mutex;

    /// A real headless-Chromium session (opt-in). Launches one reused browser + drives its event
    /// handler on a background task; each render opens/closes a page. A crashed browser surfaces as
    /// a `RenderError` (retryable) rather than a panic.
    pub struct ChromiumSession {
        browser: Mutex<Browser>,
        _handler: tokio::task::JoinHandle<()>,
    }

    impl ChromiumSession {
        /// Launch a headless browser (no-sandbox for containerized/root envs).
        pub async fn launch() -> Result<Self, RenderError> {
            let config = BrowserConfig::builder()
                .no_sandbox()
                .build()
                .map_err(RenderError::Launch)?;
            let (browser, mut handler) = Browser::launch(config)
                .await
                .map_err(|e| RenderError::Launch(e.to_string()))?;
            let handle = tokio::spawn(async move { while handler.next().await.is_some() {} });
            Ok(Self {
                browser: Mutex::new(browser),
                _handler: handle,
            })
        }
    }

    #[async_trait]
    impl RenderSession for ChromiumSession {
        async fn render(&self, url: &str) -> Result<RenderedPage, RenderError> {
            let browser = self.browser.lock().await;
            let page = browser
                .new_page(url)
                .await
                .map_err(|e| RenderError::Navigation(e.to_string()))?;
            page.wait_for_navigation()
                .await
                .map_err(|e| RenderError::Navigation(e.to_string()))?;
            let html = page
                .content()
                .await
                .map_err(|e| RenderError::Navigation(e.to_string()))?;
            let final_url = page
                .url()
                .await
                .ok()
                .flatten()
                .unwrap_or_else(|| url.to_string());
            let _ = page.close().await;
            Ok(RenderedPage {
                html,
                final_url,
                status: 200,
            })
        }
    }
}
