//! `PostgresScanRepo` — the durable scan record (P6). Two-phase: `insert_running` at POST, then
//! `set_stopped` with the event-level `ScanStopReason` (jsonb) + snapshot watermark. Runtime sqlx,
//! no `.sqlx` cache; every method binds `app.tenant` for RLS, and timestamps come from the record
//! (the injected Clock), never DB now().

use application::{ListScansQuery, RepoError, ScanRecord, ScanRepo, ScanStatus, Seq};
use async_trait::async_trait;
use domain::{Depth, PersonId, ScanId, ScanStopReason, SourceId, TenantId, Timestamp};
use sqlx::{PgPool, Row};

use crate::error::{map_json, map_sqlx};
use crate::repo::set_tenant;

/// The Postgres scan record store.
pub struct PostgresScanRepo {
    pool: PgPool,
}

impl PostgresScanRepo {
    /// Wire the store over a pool.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn status_str(s: ScanStatus) -> &'static str {
    match s {
        ScanStatus::Running => "running",
        ScanStatus::Stopped => "stopped",
    }
}

fn status_from(s: &str) -> ScanStatus {
    match s {
        "stopped" => ScanStatus::Stopped,
        _ => ScanStatus::Running,
    }
}

/// Map a `scan` row -> `ScanRecord` (sources[] + jsonb ScanStopReason reconstruction can fail -> Mapping).
fn row_to_record(r: &sqlx::postgres::PgRow) -> Result<ScanRecord, RepoError> {
    let sources: Vec<String> = r.get("sources");
    let sources = sources
        .into_iter()
        .map(SourceId::new)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| RepoError::Mapping(e.to_string()))?;
    let stopped_reason = match r.get::<Option<serde_json::Value>, _>("stopped_reason") {
        Some(v) => Some(serde_json::from_value::<ScanStopReason>(v).map_err(map_json)?),
        None => None,
    };
    Ok(ScanRecord {
        id: ScanId(r.get("id")),
        tenant: TenantId(r.get("tenant_id")),
        name: r.get("name"),
        root: PersonId(r.get("root_person_id")),
        depth: Depth(r.get::<i32, _>("depth") as u16),
        sources,
        status: status_from(&r.get::<String, _>("status")),
        stopped_reason,
        snapshot_at_seq: r.get::<i64, _>("snapshot_at_seq") as Seq,
        created_at: Timestamp::new(r.get("created_at")),
    })
}

const COLS: &str = "id, tenant_id, name, root_person_id, depth, sources, status, stopped_reason, snapshot_at_seq, created_at";

#[async_trait]
impl ScanRepo for PostgresScanRepo {
    async fn insert_running(&self, rec: &ScanRecord) -> Result<(), RepoError> {
        let sources: Vec<String> = rec.sources.iter().map(|s| s.as_str().to_string()).collect();
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, rec.tenant).await?;
        sqlx::query(
            "INSERT INTO scan(id, tenant_id, name, root_person_id, depth, sources, status, stopped_reason, snapshot_at_seq, created_at) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,NULL,$8,$9)",
        )
        .bind(rec.id.0)
        .bind(rec.tenant.0)
        .bind(&rec.name)
        .bind(rec.root.0)
        .bind(i32::from(rec.depth.0))
        .bind(&sources)
        .bind(status_str(rec.status))
        .bind(rec.snapshot_at_seq as i64)
        .bind(rec.created_at.instant())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(())
    }

    async fn set_stopped(
        &self,
        tenant: TenantId,
        id: ScanId,
        reason: &ScanStopReason,
        snapshot_at_seq: Seq,
    ) -> Result<(), RepoError> {
        let reason_json = serde_json::to_value(reason).map_err(map_json)?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        let done = sqlx::query(
            "UPDATE scan SET status = 'stopped', stopped_reason = $3, snapshot_at_seq = $4 \
             WHERE tenant_id = $1 AND id = $2",
        )
        .bind(tenant.0)
        .bind(id.0)
        .bind(reason_json)
        .bind(snapshot_at_seq as i64)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        if done.rows_affected() == 0 {
            return Err(RepoError::NotFound);
        }
        Ok(())
    }

    async fn get(&self, tenant: TenantId, id: ScanId) -> Result<Option<ScanRecord>, RepoError> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        let row = sqlx::query(&format!(
            "SELECT {COLS} FROM scan WHERE tenant_id = $1 AND id = $2"
        ))
        .bind(tenant.0)
        .bind(id.0)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        row.as_ref().map(row_to_record).transpose()
    }

    async fn list(
        &self,
        tenant: TenantId,
        q: ListScansQuery,
    ) -> Result<Vec<ScanRecord>, RepoError> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;

        // Keyset paging: an explicit `before` cursor resolves to its (created_at, id) coordinate, then
        // we return strictly-older rows. An unknown cursor -> explicit empty page (never a silent wrap).
        let cursor = match q.before {
            Some(before) => {
                let c =
                    sqlx::query("SELECT created_at, id FROM scan WHERE tenant_id = $1 AND id = $2")
                        .bind(tenant.0)
                        .bind(before.0)
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(map_sqlx)?;
                match c {
                    Some(row) => Some((
                        row.get::<time::OffsetDateTime, _>("created_at"),
                        row.get::<uuid::Uuid, _>("id"),
                    )),
                    None => {
                        tx.commit().await.map_err(map_sqlx)?;
                        return Ok(Vec::new());
                    }
                }
            }
            None => None,
        };

        let rows = match cursor {
            Some((created, id)) => sqlx::query(&format!(
                "SELECT {COLS} FROM scan WHERE tenant_id = $1 AND (created_at, id) < ($2, $3) \
                     ORDER BY created_at DESC, id DESC LIMIT $4"
            ))
            .bind(tenant.0)
            .bind(created)
            .bind(id)
            .bind(i64::from(q.limit))
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?,
            None => sqlx::query(&format!(
                "SELECT {COLS} FROM scan WHERE tenant_id = $1 \
                     ORDER BY created_at DESC, id DESC LIMIT $2"
            ))
            .bind(tenant.0)
            .bind(i64::from(q.limit))
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?,
        };
        tx.commit().await.map_err(map_sqlx)?;
        rows.iter().map(row_to_record).collect()
    }

    async fn ping(&self, tenant: TenantId) -> Result<(), RepoError> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        sqlx::query("SELECT 1")
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(())
    }
}
