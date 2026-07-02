//! The `ReportRepo` async driven port — the versioned rendered-report snapshot (NEW IN P6; P2 ships
//! neither this port nor its `report_version` table). A `ReportService` renders + `put`s a
//! `ReportVersion` per materialized person during a scan; the `ReportReady` event's `{report_id,
//! version}` come from that row, and the green ring == `exists(scan, person)`. Append-only: a new
//! render is a new version. `latest` backs `GET /scans/{id}/persons/{pid}/report`.

use async_trait::async_trait;
use domain::{PersonId, ReportId, ScanId, TenantId, Timestamp};

use crate::error::RepoError;

/// One persisted rendered report version (one per materialized person per render).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ReportVersion {
    /// The report id (minted via the injected `IdGenerator`).
    pub report_id: ReportId,
    /// The owning tenant.
    pub tenant: TenantId,
    /// The scan this report belongs to.
    pub scan_id: ScanId,
    /// The person the report is for.
    pub person_id: PersonId,
    /// Monotonic version per `(scan, person)`.
    pub version: u32,
    /// The rendered report body (a byte-stable JSON projection of the person's golden datums).
    pub rendered_json: serde_json::Value,
    /// When it was rendered (from the injected `Clock`).
    pub created_at: Timestamp,
}

/// The durable, tenant-scoped versioned report repository.
#[async_trait]
pub trait ReportRepo: Send + Sync {
    /// Persist a rendered report version (append-only).
    async fn put(&self, r: &ReportVersion) -> Result<(), RepoError>;

    /// The latest version for `(scan, person)`, or `None` (incl. cross-tenant) → 404.
    async fn latest(
        &self,
        tenant: TenantId,
        scan: ScanId,
        person: PersonId,
    ) -> Result<Option<ReportVersion>, RepoError>;

    /// Whether a report version exists for `(scan, person)` — the green-ring signal.
    async fn exists(
        &self,
        tenant: TenantId,
        scan: ScanId,
        person: PersonId,
    ) -> Result<bool, RepoError>;
}
