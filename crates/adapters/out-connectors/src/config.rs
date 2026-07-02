//! Acquisition configuration (from env at the composition root). Sensible fixed defaults now;
//! per-scan overrides arrive with P6 wiring.

use std::time::Duration;

/// Tunables for the public-web connector.
#[derive(Clone, Debug)]
pub struct AcquisitionConfig {
    /// SearXNG base URL (e.g. `http://localhost:8888`).
    pub searxng_url: String,
    /// The robots-matched User-Agent string.
    pub user_agent: String,
    /// Hard body byte cap (oversize -> `Unavailable{TooLarge}`, nothing persisted).
    pub byte_cap: usize,
    /// Total request timeout.
    pub timeout: Duration,
    /// Connect-phase timeout.
    pub connect_timeout: Duration,
    /// Max redirect hops before `Unavailable`.
    pub max_redirects: usize,
    /// Per-host GCRA quota (requests/second).
    pub rate_per_host: u32,
}

impl Default for AcquisitionConfig {
    fn default() -> Self {
        Self {
            searxng_url: "http://localhost:8888".to_string(),
            user_agent: "SafeRecruitBot/0.1 (+https://tenra.ai/bot)".to_string(),
            byte_cap: 8 * 1024 * 1024,
            timeout: Duration::from_secs(20),
            connect_timeout: Duration::from_secs(8),
            max_redirects: 5,
            rate_per_host: 2,
        }
    }
}
