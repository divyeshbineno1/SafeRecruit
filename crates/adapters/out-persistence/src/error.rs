//! The Anti-Corruption Layer: translate infra errors (`sqlx::Error`, `serde_json::Error`) into the
//! application-defined `RepoError`. No infra type ever crosses inward. (Helper fns rather than
//! `From` impls, because the orphan rule forbids `impl From<sqlx::Error> for application::RepoError`
//! from this crate — both types are foreign.)

use application::RepoError;

/// Map an `sqlx::Error` to a typed `RepoError`.
pub(crate) fn map_sqlx(e: sqlx::Error) -> RepoError {
    match &e {
        sqlx::Error::RowNotFound => RepoError::NotFound,
        sqlx::Error::Database(db) => match db.code().as_deref() {
            // exclusion_violation
            Some("23P01") => RepoError::ExclusionConflict,
            // serialization_failure / deadlock_detected
            Some("40001" | "40P01") => RepoError::SerializationConflict,
            _ => RepoError::Unavailable(db.message().to_string()),
        },
        sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed => {
            RepoError::Unavailable(e.to_string())
        }
        sqlx::Error::Io(_) => RepoError::Unavailable(e.to_string()),
        _ => RepoError::Unavailable(e.to_string()),
    }
}

/// Map a `serde_json::Error` to a typed `RepoError`.
pub(crate) fn map_json(e: serde_json::Error) -> RepoError {
    RepoError::Mapping(e.to_string())
}
