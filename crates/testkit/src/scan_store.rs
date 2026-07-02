//! In-memory reference implementations of the P6 `ScanRepo` + `ReportRepo` ports. Deterministic,
//! tenant-isolated, append-only (a new report render is a new version). The shared contract suites
//! (P6-B) prove the Postgres adapters cannot drift from these references.

use std::sync::Mutex;

use application::{
    ListScansQuery, RepoError, ReportRepo, ReportVersion, ScanRecord, ScanRepo, ScanStatus,
};
use async_trait::async_trait;
use domain::{PersonId, ScanId, ScanStopReason, TenantId};

/// The in-memory scan record store.
#[derive(Default)]
pub struct InMemoryScanRepo {
    rows: Mutex<Vec<ScanRecord>>,
}

impl InMemoryScanRepo {
    /// A fresh empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl ScanRepo for InMemoryScanRepo {
    async fn insert_running(&self, r: &ScanRecord) -> Result<(), RepoError> {
        self.rows.lock().expect("scans").push(r.clone());
        Ok(())
    }

    async fn set_stopped(
        &self,
        tenant: TenantId,
        id: ScanId,
        reason: &ScanStopReason,
        snapshot_at_seq: application::Seq,
    ) -> Result<(), RepoError> {
        let mut rows = self.rows.lock().expect("scans");
        let row = rows
            .iter_mut()
            .find(|r| r.tenant == tenant && r.id == id)
            .ok_or(RepoError::NotFound)?;
        row.status = ScanStatus::Stopped;
        row.stopped_reason = Some(reason.clone());
        row.snapshot_at_seq = snapshot_at_seq;
        Ok(())
    }

    async fn get(&self, tenant: TenantId, id: ScanId) -> Result<Option<ScanRecord>, RepoError> {
        Ok(self
            .rows
            .lock()
            .expect("scans")
            .iter()
            .find(|r| r.tenant == tenant && r.id == id)
            .cloned())
    }

    async fn list(
        &self,
        tenant: TenantId,
        q: ListScansQuery,
    ) -> Result<Vec<ScanRecord>, RepoError> {
        let rows = self.rows.lock().expect("scans");
        // Newest-first: created_at desc, then id desc (a stable total order).
        let mut mine: Vec<ScanRecord> = rows
            .iter()
            .filter(|r| r.tenant == tenant)
            .cloned()
            .collect();
        mine.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.0.cmp(&a.id.0))
        });
        // Cursor: return rows strictly OLDER than `before`. An unknown cursor is an explicit
        // end-of-list (empty page), never a silent wrap back to the newest page.
        let start = match q.before {
            Some(cursor) => match mine.iter().position(|r| r.id == cursor) {
                Some(p) => p + 1,
                None => return Ok(Vec::new()),
            },
            None => 0,
        };
        Ok(mine
            .into_iter()
            .skip(start)
            .take(q.limit as usize)
            .collect())
    }

    async fn ping(&self, _tenant: TenantId) -> Result<(), RepoError> {
        Ok(())
    }
}

/// The in-memory versioned report store.
#[derive(Default)]
pub struct InMemoryReportRepo {
    rows: Mutex<Vec<ReportVersion>>,
}

impl InMemoryReportRepo {
    /// A fresh empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl ReportRepo for InMemoryReportRepo {
    async fn put(&self, r: &ReportVersion) -> Result<(), RepoError> {
        self.rows.lock().expect("reports").push(r.clone());
        Ok(())
    }

    async fn latest(
        &self,
        tenant: TenantId,
        scan: ScanId,
        person: PersonId,
    ) -> Result<Option<ReportVersion>, RepoError> {
        Ok(self
            .rows
            .lock()
            .expect("reports")
            .iter()
            .filter(|r| r.tenant == tenant && r.scan_id == scan && r.person_id == person)
            .max_by_key(|r| r.version)
            .cloned())
    }

    async fn exists(
        &self,
        tenant: TenantId,
        scan: ScanId,
        person: PersonId,
    ) -> Result<bool, RepoError> {
        Ok(self
            .rows
            .lock()
            .expect("reports")
            .iter()
            .any(|r| r.tenant == tenant && r.scan_id == scan && r.person_id == person))
    }
}
