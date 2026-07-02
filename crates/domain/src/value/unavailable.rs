//! Connector-level absence. `FetchUnavailableReason` is DISTINCT from P1's datum-level
//! `UnavailableReason` (they would otherwise name-collide) and richer (carries HTTP/robots/rate
//! detail). `to_datum_reason()` is a TOTAL projection onto P1's enum — an exhaustive match, so a
//! future variant cannot silently fall through when an `Unavailable` becomes a
//! `DatumValue::Unavailable`. Absence is a first-class VALUE here (never `Ok(empty)`/`Err`).

use std::time::Duration;

use crate::value::datum::UnavailableReason;
use crate::value::provenance::Provenance;

/// Why a single source capture produced no content. All eight variants are projected by
/// [`FetchUnavailableReason::to_datum_reason`].
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum FetchUnavailableReason {
    /// robots.txt disallowed the path (the body was never requested).
    RobotsDisallowed {
        /// The robots.txt URL consulted.
        robots_url: String,
        /// The user-agent token the rule matched.
        matched_agent: String,
    },
    /// Rate-limited (per-host GCRA or an HTTP 429).
    RateLimited {
        /// The throttled host.
        host: String,
        /// A server-suggested wait, if any.
        retry_after: Option<Duration>,
    },
    /// A non-success HTTP status. (Struct-shaped: internal tagging cannot serialize a newtype
    /// variant wrapping a primitive.)
    HttpStatus {
        /// The HTTP status code.
        status: u16,
    },
    /// The request exceeded the fetch timeout.
    Timeout,
    /// A 200 with an empty/whitespace body.
    EmptyBody,
    /// The body exceeded the byte cap (nothing is persisted — no silent truncation).
    TooLarge {
        /// The configured cap.
        limit_bytes: u64,
        /// The observed size, if known before abort.
        observed: Option<u64>,
    },
    /// A content-type we do not parse.
    UnsupportedContentType {
        /// The offending content type.
        content_type: String,
    },
    /// An ACL-flattened, non-actionable transport failure (no infra type leaks).
    Transport {
        /// A human-readable, non-actionable detail.
        detail: String,
    },
}

impl FetchUnavailableReason {
    /// Total projection onto P1's datum-level [`UnavailableReason`]. Exhaustive by construction.
    #[must_use]
    pub fn to_datum_reason(&self) -> UnavailableReason {
        match self {
            Self::RobotsDisallowed { .. }
            | Self::HttpStatus { .. }
            | Self::TooLarge { .. }
            | Self::UnsupportedContentType { .. }
            | Self::Transport { .. } => UnavailableReason::SourceBlocked,
            Self::RateLimited { .. } => UnavailableReason::RateLimited,
            Self::Timeout => UnavailableReason::Timeout,
            Self::EmptyBody => UnavailableReason::NotFound,
        }
    }
}

/// A provenance-tagged unavailable outcome. `retryable` distinguishes a transient block (429/5xx/
/// timeout) from a permanent one (robots/404) for a future retry orchestrator.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct Unavailable {
    /// The connector-level reason.
    pub reason: FetchUnavailableReason,
    /// Recording seam: populated even on absence.
    pub provenance: Provenance,
    /// Whether a retry could plausibly succeed.
    pub retryable: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_variants() -> Vec<FetchUnavailableReason> {
        vec![
            FetchUnavailableReason::RobotsDisallowed {
                robots_url: "https://x/robots.txt".into(),
                matched_agent: "*".into(),
            },
            FetchUnavailableReason::RateLimited {
                host: "x".into(),
                retry_after: Some(Duration::from_secs(5)),
            },
            FetchUnavailableReason::HttpStatus { status: 403 },
            FetchUnavailableReason::Timeout,
            FetchUnavailableReason::EmptyBody,
            FetchUnavailableReason::TooLarge {
                limit_bytes: 1,
                observed: None,
            },
            FetchUnavailableReason::UnsupportedContentType {
                content_type: "application/pdf".into(),
            },
            FetchUnavailableReason::Transport {
                detail: "dns".into(),
            },
        ]
    }

    // Every variant must map; the exhaustive match makes a new variant a compile error here.
    #[test]
    fn to_datum_reason_is_total() {
        let expected = [
            UnavailableReason::SourceBlocked,
            UnavailableReason::RateLimited,
            UnavailableReason::SourceBlocked,
            UnavailableReason::Timeout,
            UnavailableReason::NotFound,
            UnavailableReason::SourceBlocked,
            UnavailableReason::SourceBlocked,
            UnavailableReason::SourceBlocked,
        ];
        for (fr, exp) in all_variants().into_iter().zip(expected) {
            assert_eq!(fr.to_datum_reason(), exp, "{fr:?}");
        }
    }

    // Internal tagging (`tag = "kind"`) is only valid over unit/struct variants; this proves ALL
    // eight round-trip (regression guard for the newtype-variant serde bug).
    #[test]
    fn every_variant_serde_roundtrips() {
        for fr in all_variants() {
            let j = serde_json::to_string(&fr).expect("serialize");
            assert!(j.contains("\"kind\""), "internally tagged: {j}");
            let back: FetchUnavailableReason = serde_json::from_str(&j).expect("deserialize");
            assert_eq!(back, fr);
        }
        // Spot-check the exact wire form of the previously-broken variant.
        let j = serde_json::to_string(&FetchUnavailableReason::HttpStatus { status: 429 }).unwrap();
        assert_eq!(j, r#"{"kind":"http_status","status":429}"#);
    }
}
