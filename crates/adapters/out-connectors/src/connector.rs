//! `PublicWebConnector` — the default `SourceConnector`: SearXNG discovery + polite reqwest fetch,
//! capturing raw into the RawStore, normalizing byte-offset full_text, and emitting
//! Provenance-tagged domain Datums / IdentityCandidates. Absence is always an explicit,
//! provenance-tagged `Unavailable` (never a silent empty). No SSE here — acquisition surfaces domain
//! data; events are P6.

use std::sync::Arc;

use application::{AcquisitionError, RawStore, SourceConnector};
use async_trait::async_trait;
use domain::{
    CaptureMethod, Confidence, FetchContext, FetchOutcome, FetchTarget, IdentityCandidate,
    RawCapture, RawMeta, SearchOutcome, SearchQuery, SourceKind, Unavailable,
};
use reqwest::Client;
use url::Url;

use crate::config::AcquisitionConfig;
use crate::fetcher::{FetchWire, PoliteHttpFetcher};
use crate::mapping::{
    absence_provenance, build_datum, capture_provenance, charset_of, field_of_key, is_retryable,
    platform_of_host, subject_for,
};
use crate::searxng::{CandidateSeed, SearchWire, SearxngClient};
use crate::structured_meta;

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
        let client = Client::builder()
            .user_agent(config.user_agent.clone())
            .timeout(config.timeout)
            .connect_timeout(config.connect_timeout)
            .redirect(reqwest::redirect::Policy::limited(config.max_redirects))
            .build()
            .map_err(|e| AcquisitionError::Misconfigured(format!("http client build: {e}")))?;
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

    fn raw_meta(
        &self,
        ctx: &FetchContext,
        final_url: &str,
        status: u16,
        content_type: Option<String>,
        len: usize,
    ) -> RawMeta {
        RawMeta {
            content_type,
            bytes_len: len as u64,
            fetched_final_url: final_url.to_string(),
            http_status: status,
            captured_at: domain::Timestamp::new(ctx.clock.now()),
            method: CaptureMethod::PublicWebFetch,
            source_id: SourceKind::PublicWeb.source_id(),
            tenant_id: ctx.tenant_id,
        }
    }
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
        match self.searxng.search(query).await? {
            SearchWire::Blocked(reason) => Ok(SearchOutcome::Unavailable(Unavailable {
                retryable: is_retryable(&reason),
                provenance: absence_provenance(ctx.clock.now(), &self.searxng_base),
                reason,
            })),
            SearchWire::Candidates(seeds, raw_bytes) => {
                let meta = self.raw_meta(
                    ctx,
                    &self.searxng_base,
                    200,
                    Some("application/json".into()),
                    raw_bytes.len(),
                );
                let raw = self
                    .store
                    .put(&raw_bytes, &meta)
                    .await
                    .map_err(|e| AcquisitionError::Transport(e.to_string()))?;
                let candidates = seeds
                    .iter()
                    .map(|s| self.to_candidate(s, ctx, raw.sha256))
                    .collect();
                Ok(SearchOutcome::Candidates(candidates, raw))
            }
        }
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
                let now = ctx.clock.now();
                let meta =
                    self.raw_meta(ctx, &final_url, status, content_type.clone(), bytes.len());
                let raw = self
                    .store
                    .put(&bytes, &meta)
                    .await
                    .map_err(|e| AcquisitionError::Transport(e.to_string()))?;

                let charset = charset_of(content_type.as_deref());
                let html = out_rawstore::decode(&bytes, charset.as_deref());
                let full_text = out_rawstore::normalize(raw.sha256, &html);
                self.store
                    .put_full_text(&full_text)
                    .await
                    .map_err(|e| AcquisitionError::Transport(e.to_string()))?;

                let subject = subject_for(ctx.tenant_id, &final_url);
                let provenance = capture_provenance(
                    now,
                    &target.url,
                    &final_url,
                    status,
                    content_type,
                    raw.sha256,
                    Confidence::clamp(0.6),
                );
                let datums = structured_meta::extract(&html)
                    .into_iter()
                    .map(|(k, v)| {
                        build_datum(
                            &*ctx.ids,
                            ctx.tenant_id,
                            subject,
                            field_of_key(&k),
                            &v,
                            &full_text,
                            provenance.clone(),
                            now,
                        )
                    })
                    .collect();

                Ok(FetchOutcome::Captured(RawCapture {
                    raw,
                    full_text,
                    datums,
                    provenance,
                }))
            }
        }
    }
}

impl PublicWebConnector {
    fn to_candidate(
        &self,
        seed: &CandidateSeed,
        ctx: &FetchContext,
        discovery_raw: domain::Sha256Digest,
    ) -> IdentityCandidate {
        let host = Url::parse(&seed.url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_default();
        // display: title, else the snippet, else the URL.
        let display = [seed.title.trim(), seed.content.trim(), seed.url.trim()]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or("")
            .to_string();
        // Deterministic bounded confidence from the SearXNG relevance score: [0,inf) -> [0.3, 0.9).
        let s = seed.score.max(0.0);
        let confidence = Confidence::clamp(0.3 + (s / (s + 1.0)) * 0.6);
        IdentityCandidate {
            display,
            platform: platform_of_host(&host),
            handle: None,
            url: seed.url.clone(),
            confidence,
            provenance: capture_provenance(
                ctx.clock.now(),
                &self.searxng_base,
                &seed.url,
                200,
                Some("application/json".into()),
                discovery_raw,
                confidence,
            ),
        }
    }
}
