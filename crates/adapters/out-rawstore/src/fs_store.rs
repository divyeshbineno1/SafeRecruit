//! `FsRawStore` — the filesystem, content-addressed, write-once RawStore. Blobs live at
//! `<root>/blob/<aa>/<bb>/<sha>` with `<sha>.meta.json` / `<sha>.fulltext.json` sidecars. Writes are
//! atomic (temp file in the SAME dir + rename); a second identical put is a no-op. Blocking fs work
//! runs on `spawn_blocking` so the tokio runtime is never stalled.

use std::io::Write;
use std::path::{Path, PathBuf};

use application::{RawStore, RawStoreError};
use async_trait::async_trait;
use domain::{FullText, PolicyProfile, RawBlob, RawMeta, RawRef, Sha256Digest};

use crate::full_text::sha256;

/// A production-datastore marker; the `dev` profile refuses to boot against a root containing it
/// (the P0 fail-safe, reused for the RawStore — a recording seam, not a restriction).
const PROD_MARKER: &str = ".saferecruit-production";

/// The filesystem RawStore rooted at `root`.
pub struct FsRawStore {
    root: PathBuf,
}

impl FsRawStore {
    /// Open a store at `root`. The `dev` profile refuses a production-marked root.
    pub fn new(root: impl Into<PathBuf>, profile: PolicyProfile) -> Result<Self, RawStoreError> {
        let root = root.into();
        if profile == PolicyProfile::Dev && root.join(PROD_MARKER).exists() {
            return Err(RawStoreError::DevRefusesProdRoot);
        }
        Ok(Self { root })
    }

    fn blob_path(&self, sha: &Sha256Digest) -> PathBuf {
        self.shard_path("blob", sha, "")
    }
    fn meta_path(&self, sha: &Sha256Digest) -> PathBuf {
        self.shard_path("meta", sha, ".meta.json")
    }
    fn fulltext_path(&self, sha: &Sha256Digest) -> PathBuf {
        self.shard_path("fulltext", sha, ".fulltext.json")
    }
    fn shard_path(&self, kind: &str, sha: &Sha256Digest, suffix: &str) -> PathBuf {
        let (aa, bb) = sha.shard();
        let hex = sha.to_hex();
        self.root
            .join(kind)
            .join(aa)
            .join(bb)
            .join(format!("{hex}{suffix}"))
    }
}

fn map_io(e: std::io::Error) -> RawStoreError {
    RawStoreError::Io(e.to_string())
}
fn map_json(e: serde_json::Error) -> RawStoreError {
    RawStoreError::Io(format!("sidecar json: {e}"))
}
fn map_join(e: tokio::task::JoinError) -> RawStoreError {
    RawStoreError::Io(format!("blocking task join: {e}"))
}

/// Atomically write `bytes` to `final_path` (temp file in the same dir + rename). Write-once: if the
/// target already exists it is left untouched (content-addressed, so identical bytes anyway).
fn atomic_write_once(final_path: &Path, bytes: &[u8]) -> Result<(), RawStoreError> {
    if final_path.exists() {
        return Ok(());
    }
    let dir = final_path
        .parent()
        .ok_or_else(|| RawStoreError::Io("blob path has no parent".into()))?;
    std::fs::create_dir_all(dir).map_err(map_io)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(map_io)?;
    tmp.write_all(bytes).map_err(map_io)?;
    tmp.as_file().sync_all().map_err(map_io)?;
    // persist is atomic on the same filesystem; on a lost race it re-writes identical bytes.
    tmp.persist(final_path).map_err(|e| map_io(e.error))?;
    Ok(())
}

#[async_trait]
impl RawStore for FsRawStore {
    async fn put(&self, bytes: &[u8], meta: &RawMeta) -> Result<RawRef, RawStoreError> {
        let sha = sha256(bytes);
        let blob = self.blob_path(&sha);
        let metap = self.meta_path(&sha);
        let bytes = bytes.to_vec();
        let meta = meta.clone();
        let bytes_len = bytes.len() as u64;
        let content_type = meta.content_type.clone();
        tokio::task::spawn_blocking(move || -> Result<(), RawStoreError> {
            atomic_write_once(&blob, &bytes)?;
            let meta_json = serde_json::to_vec_pretty(&meta).map_err(map_json)?;
            atomic_write_once(&metap, &meta_json)?;
            Ok(())
        })
        .await
        .map_err(map_join)??;
        Ok(RawRef {
            sha256: sha,
            bytes_len,
            content_type,
        })
    }

    async fn get(&self, sha: &Sha256Digest) -> Result<Option<RawBlob>, RawStoreError> {
        let path = self.blob_path(sha);
        let bytes = match tokio::fs::read(&path).await {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(map_io(e)),
        };
        // Best-effort content-type from the meta sidecar.
        let content_type = tokio::fs::read(self.meta_path(sha))
            .await
            .ok()
            .and_then(|m| serde_json::from_slice::<RawMeta>(&m).ok())
            .and_then(|m| m.content_type);
        Ok(Some(RawBlob {
            sha256: *sha,
            bytes,
            content_type,
        }))
    }

    async fn has(&self, sha: &Sha256Digest) -> Result<bool, RawStoreError> {
        tokio::fs::try_exists(self.blob_path(sha))
            .await
            .map_err(map_io)
    }

    async fn put_full_text(&self, ft: &FullText) -> Result<(), RawStoreError> {
        let path = self.fulltext_path(&ft.raw_sha256);
        let json = serde_json::to_vec_pretty(ft).map_err(map_json)?;
        tokio::task::spawn_blocking(move || atomic_write_once(&path, &json))
            .await
            .map_err(map_join)?
    }

    async fn full_text(&self, raw_sha: &Sha256Digest) -> Result<Option<FullText>, RawStoreError> {
        match tokio::fs::read(self.fulltext_path(raw_sha)).await {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes).map_err(map_json)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(map_io(e)),
        }
    }
}
