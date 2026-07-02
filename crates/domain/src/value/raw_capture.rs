//! The capture value objects: a content-addressed `RawRef`/`RawBlob`, the `RawMeta` sidecar, and
//! the full `RawCapture` (raw ref + normalized full_text + emitted Datums + provenance) a connector
//! returns on success. All frozen and serde-snapshot-safe. REUSES P1's `Datum`/`Provenance`/
//! `CaptureMethod`/`Timestamp`/`SourceId` and P0's `TenantId`.

use crate::ids::{SourceId, TenantId};
use crate::value::datum::Datum;
use crate::value::full_text::FullText;
use crate::value::provenance::{CaptureMethod, Provenance, Timestamp};
use crate::value::sha256::Sha256Digest;

/// A lightweight handle to a stored blob (its content address + size + type).
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct RawRef {
    /// Content address.
    pub sha256: Sha256Digest,
    /// Byte length of the stored blob.
    pub bytes_len: u64,
    /// The captured content type, if known.
    pub content_type: Option<String>,
}

/// A stored raw blob (bytes + address). Returned by `RawStore::get`.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct RawBlob {
    /// Content address.
    pub sha256: Sha256Digest,
    /// The exact captured bytes.
    pub bytes: Vec<u8>,
    /// The captured content type, if known.
    pub content_type: Option<String>,
}

/// The immutable sidecar recorded alongside every blob (`<sha>.meta.json`). Tenant-scoped even
/// though the content-addressed blob may be shared across tenants (byte-identical public pages are
/// not tenant secrets).
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct RawMeta {
    /// The captured content type.
    pub content_type: Option<String>,
    /// Byte length.
    pub bytes_len: u64,
    /// The final URL after redirects.
    pub fetched_final_url: String,
    /// The HTTP status of the capture.
    pub http_status: u16,
    /// When captured (from the injected Clock).
    pub captured_at: Timestamp,
    /// How captured (P1 `CaptureMethod`).
    pub method: CaptureMethod,
    /// The stable source key.
    pub source_id: SourceId,
    /// The owning tenant.
    pub tenant_id: TenantId,
}

/// A successful capture: the raw ref, its normalized text, the datums extracted, and provenance.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct RawCapture {
    /// The stored raw blob.
    pub raw: RawRef,
    /// The byte-offset full-text projection.
    pub full_text: FullText,
    /// The extracted datums (P1 `Datum`; stably ordered).
    pub datums: Vec<Datum>,
    /// Capture provenance (P1 `Provenance` + P3's optional HTTP fields).
    pub provenance: Provenance,
}
