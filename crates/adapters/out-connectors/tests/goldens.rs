//! Deterministic serialization goldens: the stable JSON contracts P6's API + the UI depend on.
//! Built from FIXED data (no network/ports) so they lock the wire shape without flakiness — the real
//! pipeline's behaviour + determinism are covered by scan_slice/cassettes.
//! - `unavailable_shapes`: every FetchUnavailableReason + each datum-level UnavailableReason.
//! - `provenance_optional_fields`: an acquisition Provenance (4 HTTP fields present) vs a P1
//!   Provenance (all four omitted via skip_serializing_if) — proving the additive-only extension.
//! - `scan_report_shape`: the full ScanReport envelope.

use std::time::Duration;

use application::{CaptureSummary, ScanReport, UnavailableSummary};
use domain::{
    CaptureMethod, Confidence, Datum, DatumId, DatumValue, Extractor, ExtractorVersion,
    FetchUnavailableReason, Field, IdentityCandidate, Platform, Polarity, Provenance, ScanId,
    Sha256Digest, SourceAuthority, SourceId, SourceSpan, SourceUrl, SubjectRef, TenantId,
    Timestamp, UnavailableReason, ValidInterval,
};
use time::macros::datetime;
use uuid::Uuid;

fn sha(byte: u8) -> Sha256Digest {
    Sha256Digest::from_bytes([byte; 32])
}
fn ts() -> Timestamp {
    Timestamp::new(datetime!(2020-01-01 00:00:00 UTC))
}

fn prov(acquisition: bool) -> Provenance {
    Provenance {
        source_id: SourceId::new("public_web").unwrap(),
        source_url: SourceUrl::new("https://example.test/ada").unwrap(),
        source_authority: SourceAuthority(40),
        captured_at: ts(),
        method: CaptureMethod::PublicWebFetch,
        extractor: Extractor {
            name: "structured_meta".into(),
            version: ExtractorVersion(1),
        },
        confidence: Confidence::clamp(0.6),
        raw_sha256: acquisition.then(|| sha(0xAB)),
        final_url: acquisition.then(|| "https://example.test/ada".to_string()),
        http_status: acquisition.then_some(200),
        content_type: acquisition.then(|| "text/html".to_string()),
    }
}

fn datum(field: Field, value: &str) -> Datum {
    Datum {
        id: DatumId(Uuid::from_u128(0xD1)),
        tenant: TenantId(Uuid::from_u128(0xA)),
        subject: SubjectRef::Person(domain::PersonId(Uuid::from_u128(0x100))),
        field,
        value: DatumValue::Text(value.into()),
        polarity: Polarity::Asserted,
        confidence: Confidence::clamp(0.6),
        provenance: prov(true),
        source_span: SourceSpan::new(0, value.len(), value).ok(),
        valid_time: ValidInterval {
            from: ts(),
            to: None,
        },
    }
}

#[test]
fn provenance_optional_fields_are_additive() {
    // Acquisition provenance serializes WITH the 4 HTTP fields; a P1/derived provenance OMITS them.
    insta::assert_json_snapshot!("provenance_acquisition", prov(true));
    insta::assert_json_snapshot!("provenance_p1", prov(false));
}

#[test]
fn unavailable_reason_wire_shapes() {
    let reasons = vec![
        FetchUnavailableReason::RobotsDisallowed {
            robots_url: "https://example.test/robots.txt".into(),
            matched_agent: "*".into(),
        },
        FetchUnavailableReason::RateLimited {
            host: "example.test".into(),
            retry_after: Some(Duration::from_secs(2)),
        },
        FetchUnavailableReason::HttpStatus { status: 403 },
        FetchUnavailableReason::Timeout,
        FetchUnavailableReason::EmptyBody,
        FetchUnavailableReason::TooLarge {
            limit_bytes: 8_388_608,
            observed: None,
        },
        FetchUnavailableReason::UnsupportedContentType {
            content_type: "application/pdf".into(),
        },
        FetchUnavailableReason::Transport {
            detail: "connect".into(),
        },
    ];
    insta::assert_json_snapshot!("fetch_unavailable_reasons", reasons);

    // Each datum-level UnavailableReason as a DatumValue::Unavailable (the UI's absence contract).
    let datum_unavailable: Vec<DatumValue> = [
        UnavailableReason::SourceBlocked,
        UnavailableReason::RateLimited,
        UnavailableReason::Timeout,
        UnavailableReason::ContentFilter,
        UnavailableReason::NotFound,
        UnavailableReason::ConsentMissing,
    ]
    .into_iter()
    .map(DatumValue::Unavailable)
    .collect();
    insta::assert_json_snapshot!("datum_unavailable_values", datum_unavailable);
}

#[test]
fn scan_report_envelope_shape() {
    let report = ScanReport {
        scan_id: ScanId(Uuid::from_u128(0x5)),
        name: "Ada Lovelace".into(),
        candidates: vec![IdentityCandidate {
            display: "Ada Lovelace".into(),
            platform: Platform::LinkedIn,
            handle: None,
            url: "https://linkedin.com/in/ada".into(),
            summary: None,
            confidence: Confidence::clamp(0.75),
            provenance: prov(true),
        }],
        captures: vec![CaptureSummary {
            final_url: "https://example.test/ada".into(),
            raw_sha256: sha(0xAB),
            datums: vec![
                datum(Field::Name, "Ada Lovelace"),
                datum(Field::Title, "Mathematician"),
            ],
        }],
        unavailable: vec![UnavailableSummary {
            url: "https://blocked.test/x".into(),
            reason: FetchUnavailableReason::RobotsDisallowed {
                robots_url: "https://blocked.test/robots.txt".into(),
                matched_agent: "*".into(),
            },
            provenance: prov(false),
        }],
        stopped: "completed".into(),
    };
    insta::assert_json_snapshot!("scan_report", report);
}
