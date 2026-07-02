//! `PublicWebConnector` — the default `SourceConnector`: SearXNG discovery + polite reqwest fetch.
//! Thin wrapper over the shared `pipeline` (discovery + capture) and the `PoliteHttpFetcher` egress;
//! absence is always an explicit, provenance-tagged `Unavailable`. No SSE here — acquisition surfaces
//! domain data; events are P6.

use std::sync::Arc;

use application::{AcquisitionError, RawStore, SourceConnector};
use async_trait::async_trait;
use domain::{
    FetchContext, FetchOutcome, FetchTarget, SearchOutcome, SearchQuery, SourceKind, Unavailable,
};
use reqwest::Client;

use crate::config::AcquisitionConfig;
use crate::fetcher::{FetchWire, PoliteHttpFetcher};
use crate::mapping::{absence_provenance, is_retryable};
use crate::pipeline;
use crate::searxng::SearxngClient;

/// The public-web connector.
pub struct PublicWebConnector {
    store: Arc<dyn RawStore>,
    fetcher: PoliteHttpFetcher,
    searxng: SearxngClient,
    searxng_base: String,
}

impl PublicWebConnector {
    /// Build the connector: one shared reqwest client feeds both discovery and fetch.
    pub fn new(
        config: AcquisitionConfig,
        store: Arc<dyn RawStore>,
    ) -> Result<Self, AcquisitionError> {
        let client = build_client(&config)?;
        let fetcher = PoliteHttpFetcher::new(
            client.clone(),
            config.byte_cap,
            config.rate_per_host,
            config.user_agent.clone(),
        );
        let searxng = SearxngClient::new(client, config.searxng_url.clone());
        Ok(Self {
            store,
            fetcher,
            searxng,
            searxng_base: config.searxng_url,
        })
    }
}

/// The shared, pooled reqwest client (rustls; identity bodies for byte-exact addressing).
pub(crate) fn build_client(config: &AcquisitionConfig) -> Result<Client, AcquisitionError> {
    Client::builder()
        .user_agent(config.user_agent.clone())
        .timeout(config.timeout)
        .connect_timeout(config.connect_timeout)
        .redirect(reqwest::redirect::Policy::limited(config.max_redirects))
        .build()
        .map_err(|e| AcquisitionError::Misconfigured(format!("http client build: {e}")))
}

#[async_trait]
impl SourceConnector for PublicWebConnector {
    fn source(&self) -> SourceKind {
        SourceKind::PublicWeb
    }

    async fn search(
        &self,
        query: &SearchQuery,
        ctx: &FetchContext,
    ) -> Result<SearchOutcome, AcquisitionError> {
        pipeline::discover(&self.searxng, &self.store, ctx, query, &self.searxng_base).await
    }

    async fn fetch(
        &self,
        target: &FetchTarget,
        ctx: &FetchContext,
    ) -> Result<FetchOutcome, AcquisitionError> {
        match self.fetcher.get(&target.url, ctx.politeness).await? {
            FetchWire::Blocked(reason) => Ok(FetchOutcome::Unavailable(Unavailable {
                retryable: is_retryable(&reason),
                provenance: absence_provenance(ctx.clock.now(), &target.url),
                reason,
            })),
            FetchWire::Body {
                bytes,
                final_url,
                status,
                content_type,
            } => {
                let capture = pipeline::build_capture(
                    &self.store,
                    ctx,
                    SourceKind::PublicWeb,
                    &bytes,
                    &target.url,
                    &final_url,
                    status,
                    content_type,
                )
                .await?;
                Ok(FetchOutcome::Captured(capture))
            }
        }
    }
}
