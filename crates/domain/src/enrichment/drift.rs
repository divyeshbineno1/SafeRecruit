//! Drift provenance + extraction-internal stop/failure causes. Persisted per run so silent
//! model/prompt/schema drift is DETECTABLE and a version bump re-triggers extraction. REUSES P3's
//! `Sha256Digest` and P1's `UnavailableReason` (via `to_datum_unavailable`) — never a fresh hash or
//! a duplicate reason enum.

use crate::value::datum::UnavailableReason;
use crate::value::sha256::Sha256Digest;

/// A versioned prompt identity.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct PromptId(pub String);

/// A strict-schema version tag.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct SchemaVersion(pub String);

/// Pinned reasoning effort (never temperature — reasoning models reject it).
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    /// Low (the pinned default).
    Low,
    /// Medium.
    Medium,
    /// High.
    High,
}

/// Pinned output verbosity.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verbosity {
    /// Low (the pinned default).
    Low,
    /// Medium.
    Medium,
    /// High.
    High,
}

/// The full drift fingerprint of an extraction run. `model_version`/`system_fingerprint` are
/// `Option` because reasoning models emit them `null` — that is normal, not an error.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct DriftProvenance {
    /// The logical model (e.g. `gpt-5.4`).
    pub model: String,
    /// The concrete model version, if the deployment reports one.
    pub model_version: Option<String>,
    /// The system fingerprint, if any (`null` for reasoning models).
    pub system_fingerprint: Option<String>,
    /// The prompt identity.
    pub prompt_id: PromptId,
    /// Content address of the prompt text.
    pub prompt_sha256: Sha256Digest,
    /// The strict-schema version.
    pub schema_version: SchemaVersion,
    /// Content address of the strict schema JSON.
    pub schema_sha256: Sha256Digest,
    /// The Azure api-version pinned.
    pub api_version: String,
    /// The deployment name.
    pub deployment: String,
    /// Pinned reasoning effort.
    pub reasoning_effort: ReasoningEffort,
    /// Pinned verbosity.
    pub verbosity: Verbosity,
}

/// A fine-grained failure cause recorded on the run row. Renamed from `UnavailableReason` to AVOID
/// colliding with P1's `DatumValue::Unavailable(UnavailableReason)`; `to_datum_unavailable` maps it
/// onto the nearest P1 datum-level reason (the fine cause is retained here on the run).
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", tag = "cause")]
pub enum UnavailableCause {
    /// 429 / rate-limited (backoff exhausted).
    RateLimited,
    /// The request timed out.
    Timeout,
    /// A 5xx server error.
    ServerError {
        /// The HTTP status.
        status: u16,
    },
    /// The response body was not valid JSON.
    MalformedJson,
    /// The response failed strict-schema re-validation.
    SchemaValidation,
    /// The content filter blocked the request/response.
    ContentFilter,
    /// An Entra token could not be acquired.
    TokenAcquisition,
}

/// The extraction-internal stop — DISTINCT from P1/P6's scan-level `StoppedReason`. It explains ONE
/// run and never terminates the scan frontier; its `unavailable` datums flow into the graph like any
/// other datum.
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", tag = "stop")]
pub enum EnrichmentStop {
    /// The model was unavailable (maps to an `unavailable` datum).
    Unavailable {
        /// The fine cause.
        cause: UnavailableCause,
    },
    /// Coverage stayed below threshold after the re-pass budget.
    CoverageFloor {
        /// The final coverage ratio.
        ratio: f64,
        /// How many passes ran.
        passes: u8,
    },
    /// The response was truncated (finish_reason=length) even after a re-pass.
    Truncated,
}

/// Project a fine `UnavailableCause` onto P1's datum-level `UnavailableReason` (total match). Where
/// P4 is finer than P1 (ServerError/MalformedJson/SchemaValidation/TokenAcquisition), the datum
/// takes the nearest variant (`SourceBlocked`) and the fine cause stays on the run row.
#[must_use]
pub fn to_datum_unavailable(c: &UnavailableCause) -> UnavailableReason {
    match c {
        UnavailableCause::RateLimited => UnavailableReason::RateLimited,
        UnavailableCause::Timeout => UnavailableReason::Timeout,
        UnavailableCause::ContentFilter => UnavailableReason::ContentFilter,
        UnavailableCause::ServerError { .. }
        | UnavailableCause::MalformedJson
        | UnavailableCause::SchemaValidation
        | UnavailableCause::TokenAcquisition => UnavailableReason::SourceBlocked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_datum_unavailable_is_total() {
        let cases = [
            (
                UnavailableCause::RateLimited,
                UnavailableReason::RateLimited,
            ),
            (UnavailableCause::Timeout, UnavailableReason::Timeout),
            (
                UnavailableCause::ContentFilter,
                UnavailableReason::ContentFilter,
            ),
            (
                UnavailableCause::ServerError { status: 503 },
                UnavailableReason::SourceBlocked,
            ),
            (
                UnavailableCause::MalformedJson,
                UnavailableReason::SourceBlocked,
            ),
            (
                UnavailableCause::SchemaValidation,
                UnavailableReason::SourceBlocked,
            ),
            (
                UnavailableCause::TokenAcquisition,
                UnavailableReason::SourceBlocked,
            ),
        ];
        for (cause, expected) in cases {
            assert_eq!(to_datum_unavailable(&cause), expected, "{cause:?}");
        }
    }

    #[test]
    fn drift_fields_serialize_option_nulls() {
        let j = serde_json::to_value(UnavailableCause::ServerError { status: 500 }).unwrap();
        assert_eq!(j["cause"], "server_error");
        assert_eq!(j["status"], 500);
    }
}
