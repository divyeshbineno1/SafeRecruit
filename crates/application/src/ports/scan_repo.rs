//! The `ScanRepo` async driven port — the durable, tenant-scoped scan record (NEW IN P6; P2 ships
//! neither this port nor its table). Two-phase: `insert_running` at `POST /scans`, `set_stopped`
//! when the frontier terminates. Backs GET-graph readiness, `GET /scans` (list), and cross-tenant
//! 404-by-existence. `ping` is a cheap liveness probe for `/healthz`.

use async_trait::async_trait;
use domain::{Depth, PersonId, ScanId, ScanStopReason, SourceId, TenantId, Timestamp};

use crate::error::RepoError;
use crate::ports::event_bus::Seq;

/// A scan's lifecycle status. Terminal detail lives in `stopped_reason` (a `ScanStopReason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanStatus {
    /// Persisted, orchestration in flight.
    Running,
    /// Terminated (see `stopped_reason`).
    Stopped,
}

/// The durable scan record.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ScanRecord {
    /// The scan session id.
    pub id: ScanId,
    /// The owning tenant.
    pub tenant: TenantId,
    /// The queried name.
    pub name: String,
    /// The candidate node the frontier seeded from (the `GET /graph` root).
    pub root: PersonId,
    /// The configured max depth.
    pub depth: Depth,
    /// The requested sources.
    pub sources: Vec<SourceId>,
    /// Running or Stopped.
    pub status: ScanStatus,
    /// The event-level terminal reason (jsonb), set at `set_stopped`; `None` while running.
    pub stopped_reason: Option<ScanStopReason>,
    /// The max event seq the persisted state reflects (the `X-Snapshot-Seq` watermark).
    pub snapshot_at_seq: Seq,
    /// When it was created (from the injected `Clock`).
    pub created_at: Timestamp,
}

/// Paging for `GET /scans` — newest-first, cursor + limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListScansQuery {
    /// Return only scans created strictly before this id (exclusive cursor); `None` = newest.
    pub before: Option<ScanId>,
    /// Max rows to return.
    pub limit: u32,
}

impl Default for ListScansQuery {
    fn default() -> Self {
        Self {
            before: None,
            limit: 50,
        }
    }
}

/// The durable, tenant-scoped scan repository.
#[async_trait]
pub trait ScanRepo: Send + Sync {
    /// Persist a new scan as `Running` (phase one of the two-phase start).
    async fn insert_running(&self, r: &ScanRecord) -> Result<(), RepoError>;

    /// Mark a scan `Stopped` with its terminal reason + the snapshot watermark (phase two).
    async fn set_stopped(
        &self,
        tenant: TenantId,
        id: ScanId,
        reason: &ScanStopReason,
        snapshot_at_seq: Seq,
    ) -> Result<(), RepoError>;

    /// Fetch a scan record; `None` (incl. cross-tenant) drives a 404.
    async fn get(&self, tenant: TenantId, id: ScanId) -> Result<Option<ScanRecord>, RepoError>;

    /// Tenant-scoped, newest-first scan list for `GET /scans`.
    async fn list(&self, tenant: TenantId, q: ListScansQuery)
    -> Result<Vec<ScanRecord>, RepoError>;

    /// A cheap liveness probe (a trivial tenant-scoped query) for `/healthz`.
    async fn ping(&self, tenant: TenantId) -> Result<(), RepoError>;
}
