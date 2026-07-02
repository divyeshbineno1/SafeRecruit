//! `PoliteHttpFetcher` — the single egress choke point. Every GET runs robots -> governor ->
//! byte-capped streamed body, and classifies every failure into a `FetchUnavailableReason` (never a
//! silent empty). Politeness relaxation is applied here from the resolved `PolitenessDecision`.

use std::time::Duration;

use application::AcquisitionError;
use domain::{FetchUnavailableReason, PolitenessDecision, RateMode, RobotsMode};
use reqwest::Client;
use reqwest::header::CONTENT_TYPE;
use url::Url;

use crate::acl;
use crate::politeness::{HostGovernor, RateDecision, RobotsCache};

/// A raw capture or an explicit block — the fetcher's total outcome.
pub(crate) enum FetchWire {
    /// A successful body read.
    Body {
        bytes: Vec<u8>,
        final_url: String,
        status: u16,
        content_type: Option<String>,
    },
    /// A provenance-worthy block/absence.
    Blocked(FetchUnavailableReason),
}

/// The polite fetcher (shared reqwest client + per-host robots/governor gates).
pub(crate) struct PoliteHttpFetcher {
    client: Client,
    robots: RobotsCache,
    governor: HostGovernor,
    byte_cap: usize,
    user_agent: String,
}

impl PoliteHttpFetcher {
    pub(crate) fn new(
        client: Client,
        byte_cap: usize,
        rate_per_host: u32,
        user_agent: String,
    ) -> Self {
        Self {
            robots: RobotsCache::new(client.clone(), user_agent.clone()),
            governor: HostGovernor::new(rate_per_host),
            client,
            byte_cap,
            user_agent,
        }
    }

    /// Fetch `url_str` politely. An unparseable URL is a misconfig error; everything else is either a
    /// `Body` or a `Blocked` outcome.
    pub(crate) async fn get(
        &self,
        url_str: &str,
        politeness: PolitenessDecision,
    ) -> Result<FetchWire, AcquisitionError> {
        let url = Url::parse(url_str)
            .map_err(|e| AcquisitionError::InvalidTarget(format!("unparseable url: {e}")))?;
        let host = url.host_str().unwrap_or_default().to_string();

        // robots (strict only) — the body is never requested when disallowed.
        if politeness.robots == RobotsMode::Strict && !self.robots.allowed(&url).await {
            let robots_url = texting_robots::get_robots_url(url.as_str()).unwrap_or_default();
            return Ok(FetchWire::Blocked(
                FetchUnavailableReason::RobotsDisallowed {
                    robots_url,
                    matched_agent: self.user_agent.clone(),
                },
            ));
        }

        // rate (strict only).
        if politeness.rate == RateMode::Strict
            && let RateDecision::Throttled(wait) = self.governor.check(&host)
        {
            return Ok(FetchWire::Blocked(FetchUnavailableReason::RateLimited {
                host,
                retry_after: Some(wait),
            }));
        }

        let resp = match self.client.get(url.clone()).send().await {
            Ok(r) => r,
            Err(e) => return Ok(FetchWire::Blocked(acl::classify(&e))),
        };
        let status = resp.status().as_u16();
        let final_url = resp.url().to_string();
        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);

        // A redirect can land on a different path/host whose robots rules were never consulted —
        // re-check the FINAL url under Strict so a redirect cannot be a politeness bypass.
        if politeness.robots == RobotsMode::Strict {
            let final_parsed = resp.url().clone();
            if final_parsed != url && !self.robots.allowed(&final_parsed).await {
                let robots_url =
                    texting_robots::get_robots_url(final_parsed.as_str()).unwrap_or_default();
                return Ok(FetchWire::Blocked(
                    FetchUnavailableReason::RobotsDisallowed {
                        robots_url,
                        matched_agent: self.user_agent.clone(),
                    },
                ));
            }
        }

        if status == 429 {
            let retry_after = parse_retry_after(&resp);
            return Ok(FetchWire::Blocked(FetchUnavailableReason::RateLimited {
                host,
                retry_after,
            }));
        }
        if !(200..300).contains(&status) {
            return Ok(FetchWire::Blocked(FetchUnavailableReason::HttpStatus {
                status,
            }));
        }

        // Only parse text-ish bodies; a PDF/image is an explicit unsupported outcome (not empty).
        if let Some(ct) = &content_type {
            let base = ct
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let ok = base.is_empty()
                || base.starts_with("text/")
                || base == "application/xhtml+xml"
                || base == "application/json";
            if !ok {
                return Ok(FetchWire::Blocked(
                    FetchUnavailableReason::UnsupportedContentType { content_type: base },
                ));
            }
        }

        let bytes = match read_capped(resp, self.byte_cap).await {
            Ok(b) => b,
            Err(reason) => return Ok(FetchWire::Blocked(reason)),
        };
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(FetchWire::Blocked(FetchUnavailableReason::EmptyBody));
        }

        Ok(FetchWire::Body {
            bytes,
            final_url,
            status,
            content_type,
        })
    }

    /// Periodic memory housekeeping for the per-host limiter.
    #[allow(dead_code)]
    pub(crate) fn housekeep(&self) {
        self.governor.housekeep();
    }
}

/// Read the body with a hard byte cap; exceeding it is `TooLarge` (nothing partial is emitted).
async fn read_capped(
    mut resp: reqwest::Response,
    cap: usize,
) -> Result<Vec<u8>, FetchUnavailableReason> {
    let mut buf: Vec<u8> = Vec::new();
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                if buf.len() + chunk.len() > cap {
                    return Err(FetchUnavailableReason::TooLarge {
                        limit_bytes: cap as u64,
                        observed: None,
                    });
                }
                buf.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(e) => return Err(acl::classify(&e)),
        }
    }
    Ok(buf)
}

/// Parse a `Retry-After: <seconds>` header into a `Duration` (HTTP-date form is ignored -> None).
fn parse_retry_after(resp: &reqwest::Response) -> Option<Duration> {
    resp.headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}
