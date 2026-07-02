//! `PostgresAccessLog` — append-only audit. A recording seam: writes in every profile.

use std::sync::Arc;

use application::{AccessAction, AccessEntry, AccessFilter, AccessLog, Predicate, RepoError};
use async_trait::async_trait;
use domain::{IdGenerator, PolicyProfile, TenantId, Timestamp};
use sqlx::{PgPool, Row};

use crate::error::map_sqlx;
use crate::mapping::{subject_from, subject_parts};
use crate::repo::set_tenant;

fn action_str(a: AccessAction) -> &'static str {
    match a {
        AccessAction::View => "view",
        AccessAction::Export => "export",
        AccessAction::Withhold => "withhold",
        AccessAction::Search => "search",
    }
}
fn action_from(s: &str) -> AccessAction {
    match s {
        "export" => AccessAction::Export,
        "withhold" => AccessAction::Withhold,
        "search" => AccessAction::Search,
        _ => AccessAction::View,
    }
}
fn profile_str(p: PolicyProfile) -> &'static str {
    match p {
        PolicyProfile::Dev => "dev",
        PolicyProfile::Compliant => "compliant",
        PolicyProfile::Prod => "prod",
    }
}
fn profile_from(s: &str) -> PolicyProfile {
    match s {
        "compliant" => PolicyProfile::Compliant,
        "prod" => PolicyProfile::Prod,
        _ => PolicyProfile::Dev,
    }
}

/// The Postgres access log.
pub struct PostgresAccessLog {
    pool: PgPool,
    ids: Arc<dyn IdGenerator>,
}

impl PostgresAccessLog {
    /// Wire an access log over a pool + id seam.
    #[must_use]
    pub fn new(pool: PgPool, ids: Arc<dyn IdGenerator>) -> Self {
        Self { pool, ids }
    }
}

#[async_trait]
impl AccessLog for PostgresAccessLog {
    async fn record(&self, tenant: TenantId, entry: AccessEntry) -> Result<(), RepoError> {
        let access_id = self.ids.next_id();
        let (sk, sid) = match entry.subject {
            Some(s) => {
                let (k, i) = subject_parts(s);
                (Some(k), Some(i))
            }
            None => (None, None),
        };
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        sqlx::query(
            "INSERT INTO access_log(access_id, tenant_id, actor, action, subject_kind, subject_id, predicate, policy_profile, at) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        )
        .bind(access_id)
        .bind(tenant.0)
        .bind(&entry.actor)
        .bind(action_str(entry.action))
        .bind(sk)
        .bind(sid)
        .bind(entry.predicate.as_ref().map(|p| p.0.clone()))
        .bind(profile_str(entry.policy_profile))
        .bind(entry.at.instant())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(())
    }

    async fn query(
        &self,
        tenant: TenantId,
        filter: AccessFilter,
    ) -> Result<Vec<AccessEntry>, RepoError> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        let rows = sqlx::query(
            "SELECT actor, action, subject_kind, subject_id, predicate, policy_profile, at \
             FROM access_log WHERE tenant_id = $1 \
               AND ($2::text IS NULL OR actor = $2) \
               AND ($3::text IS NULL OR action = $3) \
             ORDER BY at, access_id",
        )
        .bind(tenant.0)
        .bind(filter.actor)
        .bind(filter.action.map(action_str))
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;

        Ok(rows
            .into_iter()
            .map(|r| {
                let subject = match (
                    r.get::<Option<String>, _>("subject_kind"),
                    r.get::<Option<uuid::Uuid>, _>("subject_id"),
                ) {
                    (Some(k), Some(i)) => Some(subject_from(&k, i)),
                    _ => None,
                };
                AccessEntry {
                    actor: r.get("actor"),
                    action: action_from(&r.get::<String, _>("action")),
                    subject,
                    predicate: r.get::<Option<String>, _>("predicate").map(Predicate),
                    policy_profile: profile_from(&r.get::<String, _>("policy_profile")),
                    at: Timestamp::new(r.get("at")),
                }
            })
            .collect())
    }
}
