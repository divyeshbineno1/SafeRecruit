//! The shared `SourceConnector` contract — run against `FakeSourceConnector` AND (slice B) the real
//! `PublicWebConnector`-over-wiremock. Encodes the phase invariants: a capture is content-addressed
//! into the store, absence is a provenance-tagged `Unavailable` (never a silent success or bare
//! empty), and search is provenance-tagged.

use application::{RawStore, SourceConnector};
use domain::{
    CaptureMethod, DorkSpec, FetchContext, FetchOutcome, FetchTarget, Hints, PersonName,
    SearchOutcome, SearchQuery,
};

/// Exercise a connector against the same store it captures into. `ok_url` must be a target that
/// captures; `blocked_url` must be one that is robots-disallowed (its path contains `/blocked`) —
/// callers point these at their fixture host (wiremock for the real connector; anything for the
/// fake, which keys off the `/blocked` substring). Run under a STRICT politeness posture so robots
/// is enforced.
pub async fn source_connector_contract(
    conn: &dyn SourceConnector,
    store: &dyn RawStore,
    ctx: &FetchContext,
    ok_url: &str,
    blocked_url: &str,
) {
    // --- captured path: content-addressed + recording seams populated ---
    let ok = FetchTarget {
        url: ok_url.to_string(),
        identity: None,
    };
    match conn.fetch(&ok, ctx).await.expect("fetch ok") {
        FetchOutcome::Captured(cap) => {
            assert!(cap.raw.bytes_len > 0, "captured non-empty");
            assert!(
                store.has(&cap.raw.sha256).await.unwrap(),
                "raw blob is content-addressed into the store"
            );
            assert_eq!(
                cap.full_text.raw_sha256, cap.raw.sha256,
                "full_text points at raw"
            );
            // Recording seam: provenance populated INCLUDING the acquisition fields.
            assert_eq!(cap.provenance.raw_sha256, Some(cap.raw.sha256));
            assert_eq!(cap.provenance.http_status, Some(200));
            assert_eq!(cap.provenance.method, CaptureMethod::PublicWebFetch);
        }
        FetchOutcome::Unavailable(u) => panic!("expected a capture, got Unavailable: {u:?}"),
    }

    // --- unavailable path: absence != clean, provenance still populated, never a silent success ---
    let blocked = FetchTarget {
        url: blocked_url.to_string(),
        identity: None,
    };
    match conn.fetch(&blocked, ctx).await.expect("fetch blocked") {
        FetchOutcome::Unavailable(u) => {
            assert_eq!(
                u.provenance.method,
                CaptureMethod::PublicWebFetch,
                "provenance populated even on absence"
            );
            // The reason always projects onto a datum-level reason (total).
            let _ = u.reason.to_datum_reason();
        }
        FetchOutcome::Captured(_) => {
            panic!("a blocked target must be Unavailable, not a silent success")
        }
    }

    // --- search is provenance-tagged (a captured discovery ref or an Unavailable, never a bare Err) ---
    let q = SearchQuery {
        name: PersonName::new("Ada Lovelace").unwrap(),
        hints: Hints::default(),
        dork: DorkSpec::default(),
        page: 1,
    };
    match conn.search(&q, ctx).await.expect("search") {
        SearchOutcome::Candidates(_, raw) => {
            assert!(
                store.has(&raw.sha256).await.unwrap(),
                "discovery response is captured raw"
            );
        }
        SearchOutcome::Unavailable(u) => {
            let _ = u.reason.to_datum_reason();
        }
    }
}
