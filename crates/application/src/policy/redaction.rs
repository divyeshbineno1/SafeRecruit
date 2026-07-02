//! Protected-class redaction — the enforcement RAIL behind `PolicyGate::redaction_mode()`. Two hooks
//! bracket the LLM: `pre_llm_redact` masks protected spans in `full_text` BEFORE any model sees it
//! (offset-preserving, so byte-spans stay valid), and `post_extract_redact` drops protected-class
//! datums AFTER extraction. Both record a withholding-log entry that names the CATEGORY only, never
//! the value (the AccessLog doctrine). Under `RedactionMode::Passthrough` (dev) both are no-ops — the
//! seam is always present, the enforcement flips by profile. Toxicity-as-evidence (negated/uncertain
//! polarity) is KEPT in both profiles.
//!
//! The classifier here is a deliberately-minimal PLACEHOLDER for the real DPDP/jurisdiction engine
//! (enforcement is deferred — `AGENTS §6`); it exists so the rail is testable the day it is flipped.

use std::borrow::Cow;

use domain::value::datum::Field;
use domain::{Datum, DatumValue};

use super::profile::RedactionMode;

/// A withholding-log record. Names the withheld CATEGORY/predicate only — never the protected value.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Withheld {
    /// The category/predicate withheld (e.g. "religion", "text_span").
    pub predicate: String,
    /// The rail that fired.
    pub reason: &'static str,
}

/// The result of pre-LLM text redaction. `text` is offset-identical to the input (masking replaces
/// bytes in place), so any byte-span verified against it also indexes `full_text` correctly.
#[derive(Clone, Debug, PartialEq)]
pub struct TextRedaction<'a> {
    /// The (possibly masked) text — `Borrowed` under Passthrough (no clone).
    pub text: Cow<'a, str>,
    /// Withholding-log entries for masked regions.
    pub withheld: Vec<Withheld>,
}

/// The result of post-extraction datum redaction.
#[derive(Clone, Debug, PartialEq)]
pub struct DatumRedaction {
    /// The kept datums (protected-class ones removed under Enforce).
    pub kept: Vec<Datum>,
    /// Withholding-log entries for dropped datums.
    pub withheld: Vec<Withheld>,
}

/// The `Field::Other(_)` categories treated as protected-class (EEOC/DPDP sensitive).
const PROTECTED_CATEGORIES: &[&str] = &[
    "religion",
    "ethnicity",
    "race",
    "health",
    "disability",
    "politics",
    "sexual_orientation",
    "national_origin",
    "age",
];

/// Minimal case-insensitive protected-class term set for span masking (placeholder for the
/// jurisdiction engine). ASCII so masking is offset-preserving.
const PROTECTED_TERMS: &[&str] = &[
    "religion",
    "religious",
    "ethnicity",
    "disability",
    "pregnant",
];

/// Whether a datum asserts a protected-class attribute (by field category or a value term).
#[must_use]
fn protected_reason(datum: &Datum) -> Option<&'static str> {
    if let Field::Other(cat) = &datum.field
        && PROTECTED_CATEGORIES.contains(&cat.as_ref())
    {
        return Some("protected_class_field");
    }
    let value = match &datum.value {
        DatumValue::Text(t) => Some(t.as_str()),
        DatumValue::Normalized { raw, .. } => Some(raw.as_str()),
        DatumValue::Unavailable(_) => None,
    };
    if let Some(v) = value {
        let lower = v.to_lowercase();
        if PROTECTED_TERMS.iter().any(|t| lower.contains(t)) {
            return Some("protected_class_value");
        }
    }
    None
}

/// The predicate (category name) to log for a dropped datum — the field key, never the value.
fn field_predicate(field: &Field) -> String {
    match field {
        Field::Name => "name",
        Field::Handle => "handle",
        Field::Employer => "employer",
        Field::University => "university",
        Field::Skill => "skill",
        Field::Title => "title",
        Field::Location => "location",
        Field::Bio => "bio",
        Field::Reference => "reference",
        Field::Other(s) => s.as_ref(),
    }
    .to_string()
}

/// Mask protected-class terms in `text`, preserving byte length so downstream byte-spans stay valid.
///
/// Matches are found by a case-insensitive scan of the ORIGINAL bytes (the `PROTECTED_TERMS` are
/// ASCII) — NOT via a `to_lowercase()` copy, whose byte length can shift on a non-ASCII char and
/// mis-locate every subsequent match. Because an ASCII-term case-insensitive match implies every
/// matched byte is ASCII (a byte `>= 0x80` can never equal an ASCII byte), the mask overwrites only
/// ASCII bytes at true char boundaries: offset-preserving + UTF-8-safe by construction, and a
/// multibyte char simply never matches (so a protected term after Turkish `İ` or German `ẞ` is still
/// located + masked correctly instead of leaking to the model).
#[must_use]
pub fn pre_llm_redact(mode: RedactionMode, text: &str) -> TextRedaction<'_> {
    if mode == RedactionMode::Passthrough {
        return TextRedaction {
            text: Cow::Borrowed(text),
            withheld: Vec::new(),
        };
    }
    let bytes = text.as_bytes();
    let mut out: Option<Vec<u8>> = None;
    let mut withheld = Vec::new();
    for term in PROTECTED_TERMS {
        let tb = term.as_bytes();
        if tb.is_empty() || tb.len() > bytes.len() {
            continue;
        }
        let mut i = 0;
        while i + tb.len() <= bytes.len() {
            if bytes[i..i + tb.len()].eq_ignore_ascii_case(tb) {
                withheld.push(Withheld {
                    predicate: "text_span".to_string(),
                    reason: "protected_class_pre_llm",
                });
                let buf = out.get_or_insert_with(|| bytes.to_vec());
                for b in &mut buf[i..i + tb.len()] {
                    *b = b'X';
                }
                i += tb.len();
            } else {
                i += 1;
            }
        }
    }
    match out {
        // `buf` was built from valid UTF-8 and only ASCII bytes were overwritten -> still valid UTF-8.
        Some(buf) => TextRedaction {
            text: Cow::Owned(String::from_utf8(buf).expect("ascii mask preserves utf-8")),
            withheld,
        },
        None => TextRedaction {
            text: Cow::Borrowed(text),
            withheld,
        },
    }
}

/// Drop protected-class datums (Enforce) or pass through (Passthrough). Negated/uncertain polarity
/// (toxicity-as-evidence) is kept regardless — it is evidence, not an asserted protected attribute.
#[must_use]
pub fn post_extract_redact(mode: RedactionMode, datums: Vec<Datum>) -> DatumRedaction {
    if mode == RedactionMode::Passthrough {
        return DatumRedaction {
            kept: datums,
            withheld: Vec::new(),
        };
    }
    let mut kept = Vec::with_capacity(datums.len());
    let mut withheld = Vec::new();
    for datum in datums {
        match protected_reason(&datum) {
            Some(reason) if datum.polarity == domain::Polarity::Asserted => {
                withheld.push(Withheld {
                    predicate: field_predicate(&datum.field),
                    reason,
                });
            }
            _ => kept.push(datum),
        }
    }
    DatumRedaction { kept, withheld }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passthrough_is_a_noop_borrow() {
        let r = pre_llm_redact(RedactionMode::Passthrough, "Her religion is Anglican");
        assert!(matches!(r.text, Cow::Borrowed(_)));
        assert!(r.withheld.is_empty());
    }

    #[test]
    fn enforce_masks_ascii_term_offset_preserving() {
        let r = pre_llm_redact(RedactionMode::Enforce, "Her religion is Anglican");
        assert_eq!(r.text, "Her XXXXXXXX is Anglican");
        assert_eq!(r.text.len(), "Her religion is Anglican".len());
        assert_eq!(r.withheld.len(), 1);
    }

    #[test]
    fn enforce_masks_correctly_after_a_multibyte_char() {
        // Regression: a non-ASCII char BEFORE the term must not shift the mask. 'İ' (U+0130) is 2
        // bytes; the old `to_lowercase()`-offset approach mis-located (or skipped) the match, leaking
        // the term to the model. The term must be masked in place, byte-length preserved.
        let text = "İ religion here";
        let r = pre_llm_redact(RedactionMode::Enforce, text);
        assert_eq!(r.text.len(), text.len(), "offset-preserving");
        assert_eq!(r.text, "İ XXXXXXXX here");
        assert!(
            !r.text.to_lowercase().contains("religion"),
            "the protected term must not survive to the model"
        );
        assert_eq!(r.withheld.len(), 1);
    }

    #[test]
    fn enforce_is_case_insensitive() {
        let r = pre_llm_redact(RedactionMode::Enforce, "RELIGION and Ethnicity");
        assert!(r.text.starts_with("XXXXXXXX"));
        assert!(!r.text.to_lowercase().contains("religion"));
        assert!(!r.text.to_lowercase().contains("ethnicity"));
    }

    #[test]
    fn post_extract_drops_protected_asserted_keeps_negated_evidence() {
        use domain::value::datum::{DatumValue, Field, Polarity};
        use domain::{Confidence, DatumId, SubjectRef, TenantId};
        // Build a minimal datum via the reference-store builder shape is overkill; construct directly.
        let mk = |field: Field, pol: Polarity| Datum {
            id: DatumId(uuid::Uuid::from_u128(1)),
            tenant: TenantId(uuid::Uuid::from_u128(9)),
            subject: SubjectRef::Person(domain::PersonId(uuid::Uuid::from_u128(2))),
            field,
            value: DatumValue::Text("Anglican".to_string()),
            polarity: pol,
            confidence: Confidence::clamp(0.9),
            provenance: sample_prov(),
            source_span: None,
            valid_time: domain::value::datum::ValidInterval {
                from: domain::Timestamp::new(time::macros::datetime!(2020-01-01 0:00 UTC)),
                to: None,
            },
        };
        // Asserted protected -> dropped.
        let asserted = post_extract_redact(
            RedactionMode::Enforce,
            vec![mk(Field::Other("religion".into()), Polarity::Asserted)],
        );
        assert!(asserted.kept.is_empty());
        assert_eq!(asserted.withheld.len(), 1);
        // Negated evidence about the same protected field -> KEPT (toxicity-as-evidence).
        let negated = post_extract_redact(
            RedactionMode::Enforce,
            vec![mk(Field::Other("religion".into()), Polarity::Negated)],
        );
        assert_eq!(
            negated.kept.len(),
            1,
            "negated evidence is kept, not dropped"
        );
    }

    fn sample_prov() -> domain::Provenance {
        use domain::value::provenance::{
            CaptureMethod, Extractor, ExtractorVersion, SourceAuthority,
        };
        domain::Provenance {
            source_id: domain::SourceId::new("public_web").unwrap(),
            source_url: domain::value::provenance::SourceUrl::new("https://x").unwrap(),
            source_authority: SourceAuthority(5),
            captured_at: domain::Timestamp::new(time::macros::datetime!(2020-01-01 0:00 UTC)),
            method: CaptureMethod::Derived,
            extractor: Extractor {
                name: "llm.pass_a".to_string(),
                version: ExtractorVersion(1),
            },
            confidence: domain::Confidence::clamp(0.9),
            raw_sha256: None,
            final_url: None,
            http_status: None,
            content_type: None,
        }
    }
}
