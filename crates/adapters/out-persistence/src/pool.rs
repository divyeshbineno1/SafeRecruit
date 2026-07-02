//! Pool factory + the IN-DATASTORE boot guard. This complements P0's pre-connect host/URL guard:
//! it reads `saferecruit_meta.datastore_class` on first connect and refuses a dev process pointed at
//! a compliant/prod-tagged datastore (e.g. a restored dump), which P0's host-only check cannot see.

use application::RepoError;
use domain::PolicyProfile;
use sqlx::postgres::{PgPool, PgPoolOptions};

use crate::error::map_sqlx;

/// Connect a pool and run the in-datastore boot guard. Dev refuses a non-'dev' datastore class.
pub async fn connect(database_url: &str, profile: PolicyProfile) -> Result<PgPool, RepoError> {
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect(database_url)
        .await
        .map_err(map_sqlx)?;

    let class: String = sqlx::query_scalar("SELECT datastore_class FROM saferecruit_meta")
        .fetch_one(&pool)
        .await
        .map_err(map_sqlx)?;

    if profile == PolicyProfile::Dev && class != "dev" {
        return Err(RepoError::DevRefusesProdDatastore);
    }
    Ok(pool)
}
