//! Per-host politeness enforced INSIDE the fetch adapter (no caller can bypass it). `RobotsCache`
//! fetches/caches robots.txt per host (texting_robots); `HostGovernor` is a per-host GCRA limiter
//! (governor). Both are consulted before any body fetch. Relaxation is a PolicyGate decision applied
//! by the fetcher, not here.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::time::Duration;

use governor::clock::Clock as _;
use governor::state::keyed::DefaultKeyedStateStore;
use governor::{Quota, RateLimiter};
use reqwest::Client;
use tokio::sync::Mutex;
use url::Url;

// --- robots ---

/// Cached robots posture for one host.
#[derive(Clone)]
enum RobotsState {
    /// robots.txt bytes to match against.
    Rules(Vec<u8>),
    /// No robots.txt (404) — everything allowed.
    AllowAll,
    /// robots.txt itself errored (5xx/transport) — fail-closed under a strict profile.
    Blocked,
}

/// Fetches + caches robots.txt per host and answers `allowed`.
pub(crate) struct RobotsCache {
    client: Client,
    user_agent: String,
    cache: Mutex<BTreeMap<String, RobotsState>>,
}

impl RobotsCache {
    pub(crate) fn new(client: Client, user_agent: String) -> Self {
        Self {
            client,
            user_agent,
            cache: Mutex::new(BTreeMap::new()),
        }
    }

    /// Whether `url` may be fetched. Only consulted under a strict robots posture; a robots.txt that
    /// itself errors fails CLOSED (absence of a grant is not a grant).
    pub(crate) async fn allowed(&self, url: &Url) -> bool {
        // Key by full ORIGIN (scheme+host+port) — robots posture differs per origin, not just host.
        let key = url.origin().ascii_serialization();
        if let Some(state) = self.cache.lock().await.get(&key).cloned() {
            return decide(&state, &self.user_agent, url);
        }
        let state = self.fetch_state(url).await;
        let verdict = decide(&state, &self.user_agent, url);
        self.cache.lock().await.entry(key).or_insert(state);
        verdict
    }

    async fn fetch_state(&self, url: &Url) -> RobotsState {
        let robots_url = match texting_robots::get_robots_url(url.as_str()) {
            Ok(u) => u,
            Err(_) => return RobotsState::Blocked,
        };
        match self.client.get(&robots_url).send().await {
            Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                Ok(b) => RobotsState::Rules(b.to_vec()),
                Err(_) => RobotsState::Blocked,
            },
            Ok(resp) if resp.status() == reqwest::StatusCode::NOT_FOUND => RobotsState::AllowAll,
            Ok(_) => RobotsState::Blocked,
            Err(_) => RobotsState::Blocked,
        }
    }
}

fn decide(state: &RobotsState, ua: &str, url: &Url) -> bool {
    match state {
        RobotsState::AllowAll => true,
        RobotsState::Blocked => false,
        RobotsState::Rules(bytes) => texting_robots::Robot::new(ua, bytes)
            .map(|r| r.allowed(url.as_str()))
            .unwrap_or(false),
    }
}

// --- rate limiting ---

/// The rate decision for a host.
pub(crate) enum RateDecision {
    /// Proceed.
    Ready,
    /// Throttled; suggested wait.
    Throttled(Duration),
}

/// Per-host GCRA limiter. Real monotonic time is correct here (this is an adapter, not the domain).
pub(crate) struct HostGovernor {
    limiter: RateLimiter<String, DefaultKeyedStateStore<String>, governor::clock::DefaultClock>,
    clock: governor::clock::DefaultClock,
}

impl HostGovernor {
    pub(crate) fn new(per_sec: u32) -> Self {
        let burst = NonZeroU32::new(per_sec.max(1)).expect("max(1) is non-zero");
        let clock = governor::clock::DefaultClock::default();
        let limiter = RateLimiter::new(
            Quota::per_second(burst),
            DefaultKeyedStateStore::default(),
            clock.clone(),
        );
        Self { limiter, clock }
    }

    pub(crate) fn check(&self, host: &str) -> RateDecision {
        match self.limiter.check_key(&host.to_owned()) {
            Ok(()) => RateDecision::Ready,
            Err(not_until) => RateDecision::Throttled(not_until.wait_time_from(self.clock.now())),
        }
    }

    /// Bound memory: evict idle host buckets. Call periodically.
    pub(crate) fn housekeep(&self) {
        self.limiter.retain_recent();
    }
}
