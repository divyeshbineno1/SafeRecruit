//! Outbound source-connector adapters (P3 slice B). The default `PublicWebConnector` (SearXNG
//! discovery + polite reqwest fetch) behind the `SourceConnector` port, sharing one politeness +
//! RawStore + full_text + structured_meta pipeline. reqwest/scraper/governor/texting_robots types
//! never cross inward — only domain value objects do. Validated by the SAME `source_connector_contract`
//! the fake passes, over wiremock cassettes.

mod acl;
mod browser;
mod config;
mod connector;
mod fetcher;
mod mapping;
mod pipeline;
mod politeness;
mod searxng;
mod structured_meta;

pub use browser::{BrowserConnector, RenderError, RenderSession, RenderedPage};
pub use config::AcquisitionConfig;
pub use connector::PublicWebConnector;

#[cfg(feature = "js-render")]
pub use browser::ChromiumSession;
