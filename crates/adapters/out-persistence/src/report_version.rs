//! `PostgresReportRepo` — the versioned rendered-report snapshot (P6). Append-only; `latest` =
//! max version for a (scan, person); `exists` == the green ring. Runtime sqlx, no `.sqlx` cache;
//! every method binds `app.tenant` for RLS.

use application::{RepoError, ReportRepo, ReportVersion};
use async_trait::async_trait;
use domain::{PersonId, ReportId, ScanId, TenantId, Timestamp};
use sqlx::{PgPool, Row};

use crate::error::map_sqlx;
use crate::repo::set_tenant;

/// The Postgres versioned report store.
pub struct PostgresReportRepo {
    pool: PgPool,
}

impl PostgresReportRepo {
    /// Wire the store over a pool.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn row_to_version(r: &sqlx::postgres::PgRow) -> ReportVersion {
    ReportVersion {
        report_id: ReportId(r.get("report_id")),
        tenant: TenantId(r.get("tenant_id")),
        scan_id: ScanId(r.get("scan_id")),
        person_id: PersonId(r.get("person_id")),
        version: r.get::<i32, _>("version") as u32,
        rendered_json: r.get("rendered_json"),
        created_at: Timestamp::new(r.get("created_at")),
    }
}

const COLS: &str = "report_id, tenant_id, scan_id, person_id, version, rendered_json, created_at";

#[async_trait]
impl ReportRepo for PostgresReportRepo {
    async fn put(&self, rec: &ReportVersion) -> Result<(), RepoError> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, rec.tenant).await?;
        sqlx::query(
            "INSERT INTO report_version(report_id, tenant_id, scan_id, person_id, version, rendered_json, created_at) \
             VALUES ($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(rec.report_id.0)
        .bind(rec.tenant.0)
        .bind(rec.scan_id.0)
        .bind(rec.person_id.0)
        .bind(rec.version as i32)
        .bind(&rec.rendered_json)
        .bind(rec.created_at.instant())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(())
    }

    async fn latest(
        &self,
        tenant: TenantId,
        scan: ScanId,
        person: PersonId,
    ) -> Result<Option<ReportVersion>, RepoError> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        let row = sqlx::query(&format!(
            "SELECT {COLS} FROM report_version \
             WHERE tenant_id = $1 AND scan_id = $2 AND person_id = $3 \
             ORDER BY version DESC LIMIT 1"
        ))
        .bind(tenant.0)
        .bind(scan.0)
        .bind(person.0)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(row.as_ref().map(row_to_version))
    }

    async fn exists(
        &self,
        tenant: TenantId,
        scan: ScanId,
        person: PersonId,
    ) -> Result<bool, RepoError> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        let found: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM report_version \
             WHERE tenant_id = $1 AND scan_id = $2 AND person_id = $3)",
        )
        .bind(tenant.0)
        .bind(scan.0)
        .bind(person.0)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(found)
    }
}
