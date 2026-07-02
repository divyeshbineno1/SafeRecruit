//! Provenance — the mandatory recording seam on every datum and edge. Present in every profile
//! (dev included); this is what lets rails be a config flip later, not a rewrite.

use time::OffsetDateTime;

use crate::error::DomainError;
use crate::ids::SourceId;
use crate::value::confidence::Confidence;
use crate::value::sha256::Sha256Digest;

/// How a datum/edge was captured.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureMethod {
    /// Consent-first OAuth (highest trust for compliance).
    ConsentedOAuth,
    /// A plain public-web HTTP fetch.
    PublicWebFetch,
    /// A headless-browser render (JS-heavy pages).
    BrowserRender,
    /// A licensed data provider.
    LicensedProvider,
    /// Manually entered by an operator.
    Manual,
    /// Derived/inferred by an enrichment stage.
    Derived,
}

/// An injected source-authority rank (higher = more authoritative). Ranked by policy, not the
/// domain, so the domain stays source-agnostic.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct SourceAuthority(pub u8);

/// A monotonic extractor version (numerically ordered).
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct ExtractorVersion(pub u32);

/// The extractor that produced a datum/edge.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct Extractor {
    /// Extractor name (e.g. "ner-v2").
    pub name: String,
    /// Its version.
    pub version: ExtractorVersion,
}

/// A capture timestamp, serialized as RFC3339 UTC for stable bytes.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct Timestamp(#[serde(with = "time::serde::rfc3339")] OffsetDateTime);

impl Timestamp {
    /// Wrap an `OffsetDateTime` (sourced from the injected `Clock`, never `now_utc()` in the domain),
    /// TRUNCATED to microsecond resolution — the domain's canonical time precision, matching Postgres
    /// `timestamptz` storage. The injected `Clock` may carry nanoseconds (e.g. `OffsetDateTime::now_utc`);
    /// the domain deliberately does not, so every timestamp round-trips byte-identically through the
    /// persistence layer and the in-memory reference stores can never diverge from the Postgres adapters
    /// on ordering or equality (e.g. two scans minted in the same microsecond order identically).
    #[must_use]
    pub fn new(at: OffsetDateTime) -> Self {
        let nanos = at.nanosecond();
        let truncated = at.replace_nanosecond(nanos - (nanos % 1_000)).unwrap_or(at);
        Self(truncated)
    }

    /// The underlying instant.
    #[must_use]
    pub fn instant(self) -> OffsetDateTime {
        self.0
    }
}

/// A validated, non-empty source URL. Never panics on garbage — returns `InvalidSourceUrl`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize)]
pub struct SourceUrl(String);

impl SourceUrl {
    /// Construct a source URL, rejecting empty/whitespace-only input.
    pub fn new(url: impl Into<String>) -> Result<Self, DomainError> {
        let url = url.into();
        if url.trim().is_empty() {
            return Err(DomainError::InvalidSourceUrl);
        }
        Ok(Self(url))
    }

    /// The underlying URL string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The full provenance chain attached to every datum and edge.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct Provenance {
    /// Which source produced it.
    pub source_id: SourceId,
    /// The exact source URL.
    pub source_url: SourceUrl,
    /// The injected authority rank of the source.
    pub source_authority: SourceAuthority,
    /// When it was captured.
    pub captured_at: Timestamp,
    /// How it was captured.
    pub method: CaptureMethod,
    /// Which extractor produced it.
    pub extractor: Extractor,
    /// The extractor's confidence in this capture.
    pub confidence: Confidence,
    // --- P3 acquisition-only fields. Additive: `#[serde(default, skip_serializing_if)]` so a
    // P1/P4/manual/derived Provenance (no HTTP context) serializes BYTE-FOR-BYTE as before and the
    // frozen P1 goldens are untouched; only a web capture populates them. ---
    /// The content address of the raw blob this datum was extracted from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_sha256: Option<Sha256Digest>,
    /// The final URL after redirects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_url: Option<String>,
    /// The HTTP status of the capture.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    /// The captured content type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::Timestamp;
    use time::macros::datetime;

    #[test]
    fn timestamp_truncates_to_microseconds() {
        // Sub-microsecond nanoseconds are dropped so the domain's time matches Postgres timestamptz
        // storage — two instants in the same microsecond compare EQUAL (deterministic id-tiebreak).
        let a = Timestamp::new(datetime!(2020-01-01 00:00:00.000000_900 UTC));
        let b = Timestamp::new(datetime!(2020-01-01 00:00:00.000000_400 UTC));
        assert_eq!(a, b, "same-microsecond instants are equal after truncation");
        assert_eq!(
            a.instant().nanosecond() % 1_000,
            0,
            "sub-microsecond nanos dropped"
        );

        // Microsecond precision is preserved (only sub-microsecond is dropped).
        let c = Timestamp::new(datetime!(2020-01-01 00:00:00.123456_789 UTC));
        assert_eq!(c.instant().nanosecond(), 123_456_000);
    }
}
