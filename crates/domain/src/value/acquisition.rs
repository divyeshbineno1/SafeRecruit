//! Acquisition query + outcome value objects. `SourceKind` is the connector-strategy discriminator
//! (registry key) — DISTINCT from P1's `Platform` (an identity's platform): a `PublicWeb` connector
//! may still discover a LinkedIn/Instagram candidate. `SearchOutcome`/`FetchOutcome` make
//! `Unavailable` a first-class variant so a connector CANNOT return a silent empty.

use crate::ids::{IdentityRef, SourceId};
use crate::value::confidence::Confidence;
use crate::value::dork::DorkSpec;
use crate::value::identity::{Handle, Platform};
use crate::value::person_name::{Hints, PersonName};
use crate::value::provenance::Provenance;
use crate::value::raw_capture::{RawCapture, RawRef};
use crate::value::unavailable::Unavailable;

/// Which connector strategy to use. The registry key; `source_id()` is the stable P2 `source_kind`.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// SearXNG discovery + polite reqwest fetch.
    PublicWeb,
    /// Headless-browser (chromiumoxide) render for JS-heavy pages.
    JsRender,
}

impl SourceKind {
    /// The stable string source key (== the P2 `source.source_kind` discriminator).
    #[must_use]
    pub fn source_id(self) -> SourceId {
        let key = match self {
            Self::PublicWeb => "public_web",
            Self::JsRender => "js_render",
        };
        SourceId::new(key).expect("static source key is non-empty")
    }
}

/// A discovered identity candidate (recording seams ON — never a bare tuple).
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct IdentityCandidate {
    /// Display name/title as surfaced by discovery.
    pub display: String,
    /// The platform this candidate lives on (P1 `Platform`).
    pub platform: Platform,
    /// The platform handle, if parsed.
    pub handle: Option<Handle>,
    /// The candidate URL (validated by the adapter; a string here since `url` is not on the domain
    /// allowlist).
    pub url: String,
    /// The search-engine result snippet, if any. Search engines pre-render SPAs and index the
    /// hydrated text, so the snippet is often the only JS-free view of the person (and of walled
    /// socials like LinkedIn/Instagram) — first-class extraction evidence, not just a preview.
    pub summary: Option<String>,
    /// Discovery confidence.
    pub confidence: Confidence,
    /// Recording seam.
    pub provenance: Provenance,
}

/// A discovery query.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct SearchQuery {
    /// The candidate name.
    pub name: PersonName,
    /// Optional disambiguators.
    pub hints: Hints,
    /// The dork to render into the SearXNG query.
    pub dork: DorkSpec,
    /// 1-based page number.
    pub page: u32,
}

/// A single capture target.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct FetchTarget {
    /// The URL to fetch (adapter-validated).
    pub url: String,
    /// Optional identity context.
    pub identity: Option<IdentityRef>,
}

/// The result of discovery. Candidates carry the captured SearXNG-response `RawRef` for provenance.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum SearchOutcome {
    /// Discovered candidates + the captured discovery-response ref.
    Candidates(Vec<IdentityCandidate>, RawRef),
    /// Discovery was unavailable (provenance-tagged).
    Unavailable(Unavailable),
}

/// The result of a single capture — a total enum (no ambiguous null).
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum FetchOutcome {
    /// A successful capture.
    Captured(RawCapture),
    /// An unavailable source (provenance-tagged).
    Unavailable(Unavailable),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_kind_keys_are_stable() {
        assert_eq!(SourceKind::PublicWeb.source_id().as_str(), "public_web");
        assert_eq!(SourceKind::JsRender.source_id().as_str(), "js_render");
    }
}
