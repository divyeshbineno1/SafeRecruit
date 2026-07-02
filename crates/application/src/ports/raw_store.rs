//! The `RawStore` async DRIVEN port — a content-addressed, write-once evidence store. Application
//! layer (dyn-safe via `async-trait`); the domain value objects it returns (`RawRef`/`RawBlob`/
//! `FullText`) stay pure/sync. An in-memory fake and the fs adapter pass one shared contract suite.

use async_trait::async_trait;
use domain::{FullText, RawBlob, RawMeta, RawRef, Sha256Digest};

use super::acquisition_errors::RawStoreError;

/// Capture-raw-first store. Blobs are immutable + addressed by sha256; a second identical `put` is
/// an idempotent no-op (never a rewrite).
#[async_trait]
pub trait RawStore: Send + Sync {
    /// Store bytes write-once, returning the content-addressed ref. Idempotent for identical bytes.
    async fn put(&self, bytes: &[u8], meta: &RawMeta) -> Result<RawRef, RawStoreError>;

    /// Fetch a stored blob by content address (`None` if absent).
    async fn get(&self, sha: &Sha256Digest) -> Result<Option<RawBlob>, RawStoreError>;

    /// Whether a blob exists.
    async fn has(&self, sha: &Sha256Digest) -> Result<bool, RawStoreError>;

    /// Store the normalized full-text projection sidecar.
    async fn put_full_text(&self, ft: &FullText) -> Result<(), RawStoreError>;

    /// Fetch a stored full-text projection by its raw blob's address (`None` if absent).
    async fn full_text(&self, raw_sha: &Sha256Digest) -> Result<Option<FullText>, RawStoreError>;
}
