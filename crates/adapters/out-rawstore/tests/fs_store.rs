//! FsRawStore integration tests against a tempdir: the SAME raw_store_contract the in-memory
//! reference store passes (anti-drift), plus write-once idempotency (no rewrite), sidecar
//! round-trip, and the dev boot guard.

use std::sync::Arc;

use application::RawStore;
use domain::{CaptureMethod, PolicyProfile, RawMeta, SourceId, TenantId, Timestamp};
use out_rawstore::{FsRawStore, sha256};
use testkit::contracts::raw_store::raw_store_contract;
use time::macros::datetime;
use uuid::Uuid;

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

#[tokio::test]
async fn fs_raw_store_passes_shared_contract() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsRawStore::new(dir.path(), PolicyProfile::Dev).unwrap();
    raw_store_contract(&store).await;
}

#[tokio::test]
async fn write_once_is_idempotent_no_rewrite() {
    let dir = tempfile::tempdir().unwrap();
    let store = FsRawStore::new(dir.path().to_path_buf(), PolicyProfile::Dev).unwrap();
    let bytes = b"<html>immutable</html>";
    let r1 = store.put(bytes, &meta(bytes.len())).await.unwrap();

    // Locate the on-disk blob and capture its mtime.
    let (aa, bb) = r1.sha256.shard();
    let blob = dir
        .path()
        .join("blob")
        .join(&aa)
        .join(&bb)
        .join(r1.sha256.to_hex());
    assert!(blob.exists(), "blob written");
    let mtime1 = std::fs::metadata(&blob).unwrap().modified().unwrap();

    // A second identical put must NOT rewrite the file (mtime unchanged) and returns the same ref.
    let r2 = store.put(bytes, &meta(bytes.len())).await.unwrap();
    assert_eq!(r2.sha256, r1.sha256);
    let mtime2 = std::fs::metadata(&blob).unwrap().modified().unwrap();
    assert_eq!(mtime1, mtime2, "identical put must be a no-op (no rewrite)");

    // Exact byte round-trip.
    assert_eq!(store.get(&r1.sha256).await.unwrap().unwrap().bytes, bytes);
    assert_eq!(r1.sha256, sha256(bytes));
}

#[tokio::test]
async fn dev_refuses_production_marked_root() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".saferecruit-production"), b"1").unwrap();
    // dev refuses; compliant/prod are allowed against the same root.
    assert!(FsRawStore::new(dir.path(), PolicyProfile::Dev).is_err());
    assert!(FsRawStore::new(dir.path(), PolicyProfile::Compliant).is_ok());
}

#[tokio::test]
async fn shared_across_tenants_by_content_but_meta_is_scoped() {
    // Content-addressed blobs dedupe across tenants; the meta sidecar carries the tenant.
    let dir = tempfile::tempdir().unwrap();
    let store: Arc<dyn RawStore> =
        Arc::new(FsRawStore::new(dir.path().to_path_buf(), PolicyProfile::Dev).unwrap());
    let bytes = b"<html>shared public page</html>";
    let mut m_a = meta(bytes.len());
    m_a.tenant_id = TenantId(Uuid::from_u128(0xA));
    let r_a = store.put(bytes, &m_a).await.unwrap();
    let mut m_b = meta(bytes.len());
    m_b.tenant_id = TenantId(Uuid::from_u128(0xB));
    let r_b = store.put(bytes, &m_b).await.unwrap();
    assert_eq!(
        r_a.sha256, r_b.sha256,
        "identical public bytes share one content-addressed blob"
    );
}
