//! Content utilities shared by the RawStore + the connectors: sha256 content addressing, charset
//! decode (encoding_rs), and the byte-offset `full_text` projection (dom_smoothie readability +
//! whatlang). Deterministic: same bytes -> same digest -> same text -> same offsets. No infra type
//! leaks — inputs/outputs are `&[u8]`/`&str`/domain value objects.

use domain::{FullText, Lang, Sha256Digest};
use sha2::{Digest, Sha256};

/// The sha256 content address of `bytes` (the exact scheme the InMemoryRawStore fake uses).
#[must_use]
pub fn sha256(bytes: &[u8]) -> Sha256Digest {
    let mut h = Sha256::new();
    h.update(bytes);
    Sha256Digest::from_bytes(h.finalize().into())
}

/// Decode raw HTTP body bytes to a UTF-8 `String`, honoring an optional charset label from the
/// Content-Type header; defaults to UTF-8. Never fails (malformed bytes become U+FFFD).
#[must_use]
pub fn decode(bytes: &[u8], charset: Option<&str>) -> String {
    let enc = charset
        .and_then(|c| encoding_rs::Encoding::for_label(c.trim().trim_matches('"').as_bytes()))
        .unwrap_or(encoding_rs::UTF_8);
    enc.decode(bytes).0.into_owned()
}

/// Project decoded HTML into a normalized, content-complete `full_text` with a byte-offset
/// coordinate system, plus a detected language. Boilerplate is stripped by dom_smoothie's
/// readability; if readability fails on a thin page (`GrabFailed`), fall back to a deterministic
/// tag strip rather than a silent empty.
#[must_use]
pub fn normalize(raw_sha256: Sha256Digest, html: &str) -> FullText {
    let text = readability_text(html).unwrap_or_else(|| strip_tags(html));
    let full_text_sha256 = sha256(text.as_bytes());
    let lang = whatlang::detect(&text)
        .filter(whatlang::Info::is_reliable)
        .map(|info| Lang(info.lang().code().to_string()));
    FullText {
        raw_sha256,
        byte_len: text.len() as u64,
        full_text_sha256,
        lang,
        full_text: text,
    }
}

/// dom_smoothie readability extraction; `None` if it cannot find an article (thin page).
fn readability_text(html: &str) -> Option<String> {
    let mut r = dom_smoothie::Readability::new(html, None, None).ok()?;
    let article = r.parse().ok()?;
    let text = article.text_content.trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

/// A deterministic, dependency-light tag strip: drop everything between `<`..`>`, decode a few
/// common entities, and collapse runs of whitespace. Used only when readability declines a page.
fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    // Decode &amp; LAST so the '&' it yields cannot be re-consumed by another entity
    // (e.g. "&amp;lt;" must become "&lt;", not "<").
    let decoded = out
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_is_stable_and_content_addressed() {
        assert_eq!(sha256(b"hello"), sha256(b"hello"));
        assert_ne!(sha256(b"hello"), sha256(b"world"));
    }

    #[test]
    fn decode_defaults_utf8_and_honors_label() {
        assert_eq!(decode("héllo".as_bytes(), None), "héllo");
        // windows-1252 0xE9 == é
        assert_eq!(decode(&[b'h', 0xE9], Some("windows-1252")), "hé");
        // unknown label falls back to utf-8
        assert_eq!(decode(b"ok", Some("no-such-charset")), "ok");
    }

    #[test]
    fn normalize_produces_byte_offset_text_and_lang() {
        let html = "<html><head><title>T</title></head><body><article><h1>Ada Lovelace</h1>\
            <p>Ada Lovelace was an English mathematician and writer, chiefly known for her work on \
            the Analytical Engine. She was the first to recognise that the machine had applications \
            beyond pure calculation.</p></article></body></html>";
        let ft = normalize(sha256(html.as_bytes()), html);
        assert!(
            ft.full_text.contains("mathematician"),
            "content preserved: {}",
            ft.full_text
        );
        assert_eq!(ft.byte_len, ft.full_text.len() as u64);
        assert_eq!(ft.full_text_sha256, sha256(ft.full_text.as_bytes()));
        // A valid byte-offset span round-trips.
        let i = ft.full_text.find("Ada Lovelace").unwrap();
        assert_eq!(ft.slice(i, i + "Ada Lovelace".len()), Some("Ada Lovelace"));
    }

    #[test]
    fn strip_tags_fallback_is_deterministic() {
        let s = strip_tags("<p>hi &amp; <b>bye</b></p>");
        assert_eq!(s, "hi & bye");
        // &amp; is decoded LAST so an escaped entity is not double-unescaped.
        assert_eq!(strip_tags("<p>&amp;lt;</p>"), "&lt;");
    }
}
