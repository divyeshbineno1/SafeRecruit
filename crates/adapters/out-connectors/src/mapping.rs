//! Adapter -> domain mapping: host -> `Platform`, structured-meta key -> `Field`, a deterministic
//! subject id per (tenant, url), and the capture `Provenance`/`Datum` builders. Keeps every
//! scraper/reqwest type on the adapter side.

use std::str::FromStr;

use domain::{
    CaptureMethod, Confidence, Datum, DatumId, DatumValue, Extractor, ExtractorVersion,
    FetchUnavailableReason, Field, FullText, IdGenerator, Platform, Polarity, Provenance,
    Sha256Digest, SourceAuthority, SourceKind, SourceSpan, SourceUrl, SubjectRef, TenantId,
    Timestamp, ValidInterval,
};
use mime::Mime;
use uuid::Uuid;

/// The platform a URL's host most likely belongs to (best-effort; `PublicWeb` otherwise).
#[must_use]
pub(crate) fn platform_of_host(host: &str) -> Platform {
    let h = host.trim_start_matches("www.").to_ascii_lowercase();
    // Anchor on a dot boundary / exact host so `evillinkedin.com` is NOT LinkedIn.
    let is = |domain: &str| h == domain || h.ends_with(&format!(".{domain}"));
    if is("linkedin.com") {
        Platform::LinkedIn
    } else if is("instagram.com") {
        Platform::Instagram
    } else if is("x.com") || is("twitter.com") {
        Platform::X
    } else if is("tiktok.com") {
        Platform::TikTok
    } else {
        Platform::PublicWeb
    }
}

/// Map a structured-meta key onto a domain `Field`.
#[must_use]
pub(crate) fn field_of_key(key: &str) -> Field {
    match key {
        "name" => Field::Name,
        "jobTitle" | "og:title" | "twitter:title" => Field::Title,
        "worksFor.name" => Field::Employer,
        "alumniOf.name" => Field::University,
        "og:description" => Field::Bio,
        other => Field::Other(other.into()),
    }
}

/// A deterministic subject person id for a captured page: `uuid_v5(URL, tenant|final_url)`. Page
/// datums from one URL share this subject; identity resolution (P4+) rebinds to the canonical person.
#[must_use]
pub(crate) fn subject_for(tenant: TenantId, final_url: &str) -> SubjectRef {
    let name = format!("{}|{}", tenant.0, final_url);
    SubjectRef::Person(domain::PersonId(Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        name.as_bytes(),
    )))
}

/// The P1 `CaptureMethod` for a connector kind (browser renders vs a plain HTTP fetch).
#[must_use]
pub(crate) fn method_of(kind: SourceKind) -> CaptureMethod {
    match kind {
        SourceKind::PublicWeb => CaptureMethod::PublicWebFetch,
        SourceKind::JsRender => CaptureMethod::BrowserRender,
    }
}

/// Build the capture `Provenance` (recording seam) with the P3 HTTP fields populated. `kind` sets
/// the stable source key + the `CaptureMethod` (public-web fetch vs browser render).
#[allow(clippy::too_many_arguments)]
#[must_use]
pub(crate) fn capture_provenance(
    now: time::OffsetDateTime,
    kind: SourceKind,
    source_url: &str,
    final_url: &str,
    status: u16,
    content_type: Option<String>,
    raw_sha256: Sha256Digest,
    confidence: Confidence,
) -> Provenance {
    Provenance {
        source_id: kind.source_id(),
        source_url: SourceUrl::new(source_url)
            .unwrap_or_else(|_| SourceUrl::new("about:blank").unwrap()),
        source_authority: SourceAuthority(40),
        captured_at: Timestamp::new(now),
        method: method_of(kind),
        extractor: Extractor {
            name: "structured_meta".to_string(),
            version: ExtractorVersion(1),
        },
        confidence,
        raw_sha256: Some(raw_sha256),
        final_url: Some(final_url.to_string()),
        http_status: Some(status),
        content_type,
    }
}

/// Provenance for an ABSENCE (blocked/unavailable): no raw blob, HTTP fields left `None`. The
/// recording seam is still fully populated so an `Unavailable` is provenance-tagged.
#[must_use]
pub(crate) fn absence_provenance(now: time::OffsetDateTime, source_url: &str) -> Provenance {
    Provenance {
        source_id: SourceKind::PublicWeb.source_id(),
        source_url: SourceUrl::new(source_url)
            .unwrap_or_else(|_| SourceUrl::new("about:blank").unwrap()),
        source_authority: SourceAuthority(40),
        captured_at: Timestamp::new(now),
        method: CaptureMethod::PublicWebFetch,
        extractor: Extractor {
            name: "public_web".to_string(),
            version: ExtractorVersion(1),
        },
        confidence: Confidence::clamp(0.0),
        raw_sha256: None,
        final_url: Some(source_url.to_string()),
        http_status: None,
        content_type: None,
    }
}

/// The charset label from a Content-Type header value (for encoding_rs), if present.
#[must_use]
pub(crate) fn charset_of(content_type: Option<&str>) -> Option<String> {
    content_type
        .and_then(|c| Mime::from_str(c).ok())
        .and_then(|m| m.get_param(mime::CHARSET).map(|n| n.as_str().to_owned()))
}

/// Whether a block is worth retrying later (transient) vs permanent.
#[must_use]
pub(crate) fn is_retryable(reason: &FetchUnavailableReason) -> bool {
    match reason {
        FetchUnavailableReason::RateLimited { .. }
        | FetchUnavailableReason::Timeout
        | FetchUnavailableReason::Transport { .. } => true,
        FetchUnavailableReason::HttpStatus { status } => *status >= 500,
        FetchUnavailableReason::RobotsDisallowed { .. }
        | FetchUnavailableReason::EmptyBody
        | FetchUnavailableReason::TooLarge { .. }
        | FetchUnavailableReason::UnsupportedContentType { .. } => false,
    }
}

/// Assemble one extracted datum: value + a byte-offset span into `full_text` when the value is found.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_datum(
    ids: &dyn IdGenerator,
    tenant: TenantId,
    subject: SubjectRef,
    field: Field,
    value: &str,
    full_text: &FullText,
    provenance: Provenance,
    now: time::OffsetDateTime,
) -> Datum {
    // A byte-offset span if the value appears verbatim in full_text; otherwise no grounding span.
    let source_span = full_text
        .full_text
        .find(value)
        .and_then(|start| SourceSpan::new(start, start + value.len(), value).ok());
    Datum {
        id: DatumId(ids.next_id()),
        tenant,
        subject,
        field,
        value: DatumValue::Text(value.to_string()),
        polarity: Polarity::Asserted,
        confidence: provenance.confidence,
        provenance,
        source_span,
        valid_time: ValidInterval {
            from: Timestamp::new(now),
            to: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_matching_is_dot_anchored() {
        assert_eq!(platform_of_host("www.linkedin.com"), Platform::LinkedIn);
        assert_eq!(platform_of_host("in.linkedin.com"), Platform::LinkedIn);
        assert_eq!(platform_of_host("mobile.x.com"), Platform::X);
        assert_eq!(platform_of_host("twitter.com"), Platform::X);
        assert_eq!(platform_of_host("tiktok.com"), Platform::TikTok);
        // Look-alike hosts must NOT be mislabeled as a first-party platform.
        assert_eq!(platform_of_host("evillinkedin.com"), Platform::PublicWeb);
        assert_eq!(platform_of_host("notx.com"), Platform::PublicWeb);
        assert_eq!(platform_of_host("example.org"), Platform::PublicWeb);
    }
}
