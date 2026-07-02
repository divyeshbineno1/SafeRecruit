//! Outbound source-connector adapters (P0 stub). The SearXNG/web connectors + anti-bot pool
//! (reqwest/scraper/governor/chromiumoxide) arrive in P3.

/// The phase in which this adapter gains real infra dependencies.
///
/// ```
/// assert_eq!(out_connectors::infra_arrives_in(), "P3");
/// ```
#[must_use]
pub fn infra_arrives_in() -> &'static str {
    "P3"
}
