//! The capture pipeline shared by the reqwest and browser connectors: fetched bytes -> RawStore ->
//! byte-offset full_text -> structured_meta datums -> RawCapture; and SearXNG discovery -> candidates.
//! Both connectors reuse this so the browser path is byte-identical to the HTTP path (only the byte
//! source + CaptureMethod differ).

use std::sync::Arc;

use application::{AcquisitionError, RawStore};
use domain::{
    CaptureMethod, Confidence, FetchContext, IdentityCandidate, RawCapture, RawMeta, SearchOutcome,
    SearchQuery, Sha256Digest, SourceKind, Timestamp, Unavailable,
};
use url::Url;

use crate::mapping::{
    absence_provenance, build_datum, capture_provenance, charset_of, field_of_key, is_retryable,
    method_of, platform_of_host, subject_for,
};
use crate::searxng::{CandidateSeed, SearchWire, SearxngClient};
use crate::structured_meta;

fn to_acq(e: application::RawStoreError) -> AcquisitionError {
    AcquisitionError::Transport(e.to_string())
}

/// Build a `RawCapture` from fetched bytes: store the raw blob, normalize the byte-offset full_text,
/// and extract structured-meta datums. `kind` sets the source key + `CaptureMethod`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn build_capture(
    store: &Arc<dyn RawStore>,
    ctx: &FetchContext,
    kind: SourceKind,
    bytes: &[u8],
    source_url: &str,
    final_url: &str,
    status: u16,
    content_type: Option<String>,
) -> Result<RawCapture, AcquisitionError> {
    let now = ctx.clock.now();
    let meta = RawMeta {
        content_type: content_type.clone(),
        bytes_len: bytes.len() as u64,
        fetched_final_url: final_url.to_string(),
        http_status: status,
        captured_at: Timestamp::new(now),
        method: method_of(kind),
        source_id: kind.source_id(),
        tenant_id: ctx.tenant_id,
    };
    let raw = store.put(bytes, &meta).await.map_err(to_acq)?;

    let charset = charset_of(content_type.as_deref());
    let html = out_rawstore::decode(bytes, charset.as_deref());
    let full_text = out_rawstore::normalize(raw.sha256, &html);
    store.put_full_text(&full_text).await.map_err(to_acq)?;

    let subject = subject_for(ctx.tenant_id, final_url);
    let provenance = capture_provenance(
        now,
        kind,
        source_url,
        final_url,
        status,
        content_type,
        raw.sha256,
        Confidence::clamp(0.6),
    );
    let datums = structured_meta::extract(&html)
        .into_iter()
        .map(|(k, v)| {
            build_datum(
                &*ctx.ids,
                ctx.tenant_id,
                subject,
                field_of_key(&k),
                &v,
                &full_text,
                provenance.clone(),
                now,
            )
        })
        .collect();

    Ok(RawCapture {
        raw,
        full_text,
        datums,
        provenance,
    })
}

/// Discovery: SearXNG search -> candidates (+ the captured discovery-response ref), or an
/// `Unavailable` outcome. Discovery is always plain HTTP (even for the browser connector).
pub(crate) async fn discover(
    searxng: &SearxngClient,
    store: &Arc<dyn RawStore>,
    ctx: &FetchContext,
    query: &SearchQuery,
    searxng_base: &str,
) -> Result<SearchOutcome, AcquisitionError> {
    match searxng.search(query).await? {
        SearchWire::Blocked(reason) => Ok(SearchOutcome::Unavailable(Unavailable {
            retryable: is_retryable(&reason),
            provenance: absence_provenance(ctx.clock.now(), searxng_base),
            reason,
        })),
        SearchWire::Candidates(seeds, raw_bytes) => {
            let meta = RawMeta {
                content_type: Some("application/json".into()),
                bytes_len: raw_bytes.len() as u64,
                fetched_final_url: searxng_base.to_string(),
                http_status: 200,
                captured_at: Timestamp::new(ctx.clock.now()),
                method: CaptureMethod::PublicWebFetch,
                source_id: SourceKind::PublicWeb.source_id(),
                tenant_id: ctx.tenant_id,
            };
            let raw = store.put(&raw_bytes, &meta).await.map_err(to_acq)?;
            let candidates = seeds
                .iter()
                .map(|s| to_candidate(s, ctx, searxng_base, raw.sha256))
                .collect();
            Ok(SearchOutcome::Candidates(candidates, raw))
        }
    }
}

fn to_candidate(
    seed: &CandidateSeed,
    ctx: &FetchContext,
    searxng_base: &str,
    discovery_raw: Sha256Digest,
) -> IdentityCandidate {
    let host = Url::parse(&seed.url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default();
    let display = [seed.title.trim(), seed.content.trim(), seed.url.trim()]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or("")
        .to_string();
    // Deterministic bounded confidence from the SearXNG relevance score: [0,inf) -> [0.3, 0.9).
    let s = seed.score.max(0.0);
    let confidence = Confidence::clamp(0.3 + (s / (s + 1.0)) * 0.6);
    let summary = {
        let c = seed.content.trim();
        (!c.is_empty()).then(|| c.to_string())
    };
    IdentityCandidate {
        display,
        platform: platform_of_host(&host),
        handle: None,
        url: seed.url.clone(),
        summary,
        confidence,
        provenance: capture_provenance(
            ctx.clock.now(),
            SourceKind::PublicWeb,
            searxng_base,
            &seed.url,
            200,
            Some("application/json".into()),
            discovery_raw,
            confidence,
        ),
    }
}
