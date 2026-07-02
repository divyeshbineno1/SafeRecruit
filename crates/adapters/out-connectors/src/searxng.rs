//! `SearxngClient` — discovery via a self-hosted SearXNG metasearch. Renders the dork into a single
//! `GET /search?format=json&...`, asserts a JSON response (an HTML/limited response is a LOUD
//! `Misconfigured` error, never a silent empty), and parses `results[]` into candidate seeds while
//! capturing the raw JSON for provenance.

use application::AcquisitionError;
use domain::{FetchUnavailableReason, SearchQuery};
use reqwest::Client;
use reqwest::header::CONTENT_TYPE;
use url::Url;

use crate::acl;

/// A parsed SearXNG hit (connector maps it to a domain `IdentityCandidate`).
pub(crate) struct CandidateSeed {
    pub url: String,
    pub title: String,
    pub content: String,
    pub score: f64,
}

/// Discovery outcome + the captured raw JSON body.
pub(crate) enum SearchWire {
    Candidates(Vec<CandidateSeed>, Vec<u8>),
    Blocked(FetchUnavailableReason),
}

#[derive(serde::Deserialize)]
struct SearxngResponse {
    #[serde(default)]
    results: Vec<SearxngResult>,
}

#[derive(serde::Deserialize)]
struct SearxngResult {
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    score: f64,
}

/// The SearXNG discovery client over the shared reqwest client.
pub(crate) struct SearxngClient {
    client: Client,
    base_url: String,
}

impl SearxngClient {
    pub(crate) fn new(client: Client, base_url: String) -> Self {
        Self {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
        }
    }

    /// The rendered query string: candidate name plus any dork operators.
    fn query_string(query: &SearchQuery) -> String {
        let dork = query.dork.render();
        if dork.is_empty() {
            query.name.as_str().to_string()
        } else {
            format!("{} {}", query.name.as_str(), dork)
        }
    }

    pub(crate) async fn search(&self, query: &SearchQuery) -> Result<SearchWire, AcquisitionError> {
        let page = query.page.max(1).to_string();
        let url = Url::parse_with_params(
            &format!("{}/search", self.base_url),
            &[
                ("q", Self::query_string(query).as_str()),
                ("format", "json"),
                ("pageno", page.as_str()),
                ("safesearch", "0"),
            ],
        )
        .map_err(|e| AcquisitionError::Misconfigured(format!("bad SEARXNG_URL: {e}")))?;

        let resp = match self.client.get(url).send().await {
            Ok(r) => r,
            // SearXNG unreachable is discovery-unavailable, not a fatal misconfig.
            Err(e) => return Ok(SearchWire::Blocked(acl::classify(&e))),
        };
        let status = resp.status().as_u16();
        if status == 429 {
            // A transient SearXNG rate-limit is retryable (matches the fetch path).
            let host = Url::parse(&self.base_url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
                .unwrap_or_default();
            let retry_after = resp
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
                .map(std::time::Duration::from_secs);
            return Ok(SearchWire::Blocked(FetchUnavailableReason::RateLimited {
                host,
                retry_after,
            }));
        }
        if !(200..300).contains(&status) {
            return Ok(SearchWire::Blocked(FetchUnavailableReason::HttpStatus {
                status,
            }));
        }

        // format=json must be honored; an HTML/limited response is a LOUD misconfig.
        let is_json = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.contains("application/json"));
        if !is_json {
            return Err(AcquisitionError::Misconfigured(
                "SearXNG did not return JSON (limiter on or formats missing 'json')".to_string(),
            ));
        }

        let bytes = resp
            .bytes()
            .await
            .map_err(|e| AcquisitionError::Transport(e.to_string()))?
            .to_vec();
        let parsed: SearxngResponse = serde_json::from_slice(&bytes).map_err(|e| {
            AcquisitionError::Misconfigured(format!("unparseable SearXNG JSON: {e}"))
        })?;

        let seeds = parsed
            .results
            .into_iter()
            .map(|r| CandidateSeed {
                url: r.url,
                title: r.title,
                content: r.content,
                score: r.score,
            })
            .collect();
        Ok(SearchWire::Candidates(seeds, bytes))
    }
}
