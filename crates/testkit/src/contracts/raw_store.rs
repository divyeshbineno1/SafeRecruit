//! The shared `RawStore` contract — run against BOTH `InMemoryRawStore` and the real `FsRawStore`
//! (slice B) so they cannot drift. Content-addressing, write-once idempotency, exact round-trip,
//! full-text sidecar, and missing-key => None.

use application::RawStore;
use domain::{CaptureMethod, FullText, Lang, RawMeta, SourceId, TenantId, Timestamp};
use time::macros::datetime;
use uuid::Uuid;

use crate::acquisition::sha256_digest;

fn meta(len: usize) -> RawMeta {
    RawMeta {
        content_type: Some("text/html".into()),
        bytes_len: len as u64,
        fetched_final_url: "https://example.test/p".into(),
        http_status: 200,
        captured_at: Timestamp::new(datetime!(2020-01-01 00:00:00 UTC)),
        method: CaptureMethod::PublicWebFetch,
        source_id: SourceId::new("public_web").unwrap(),
        tenant_id: TenantId(Uuid::from_u128(0xA)),
    }
}

/// Exercise the full `RawStore` surface.
pub async fn raw_store_contract(store: &dyn RawStore) {
    // Multibyte bytes prove the store is byte-exact (not text-mangling).
    let bytes = "<html>hello 😀 नमस्ते</html>".as_bytes();
    let r = store.put(bytes, &meta(bytes.len())).await.expect("put");
    assert_eq!(
        r.sha256,
        sha256_digest(bytes),
        "content-addressed by sha256"
    );
    assert_eq!(r.bytes_len, bytes.len() as u64);

    assert!(store.has(&r.sha256).await.unwrap(), "has after put");
    let blob = store.get(&r.sha256).await.unwrap().expect("get present");
    assert_eq!(blob.bytes, bytes, "exact byte round-trip");
    assert_eq!(blob.sha256, r.sha256);

    // Write-once: a second identical put is an idempotent no-op with the same address.
    let r2 = store
        .put(bytes, &meta(bytes.len()))
        .await
        .expect("put again");
    assert_eq!(r2.sha256, r.sha256, "idempotent put");
    assert_eq!(
        store.get(&r.sha256).await.unwrap().unwrap().bytes,
        bytes,
        "blob unchanged after re-put"
    );

    // Full-text sidecar round-trips.
    let ft = FullText {
        raw_sha256: r.sha256,
        full_text: "hello".into(),
        full_text_sha256: sha256_digest(b"hello"),
        lang: Some(Lang("en".into())),
        byte_len: 5,
    };
    store.put_full_text(&ft).await.expect("put full_text");
    assert_eq!(store.full_text(&r.sha256).await.unwrap(), Some(ft));

    // Missing key => None / false (absence is explicit, never a panic).
    let missing = sha256_digest(b"never stored");
    assert!(!store.has(&missing).await.unwrap());
    assert!(store.get(&missing).await.unwrap().is_none());
    assert!(store.full_text(&missing).await.unwrap().is_none());
}
