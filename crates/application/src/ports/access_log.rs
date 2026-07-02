//! The `AccessLog` port — an append-only who-viewed/exported/withheld audit. A recording seam:
//! ALWAYS ON in every profile; only the redaction hook's behaviour differs (compliant withholds +
//! logs a `withhold` entry carrying the predicate ONLY, never the value).

use async_trait::async_trait;

use domain::{PolicyProfile, SubjectRef, TenantId, Timestamp};

use super::person_graph::Predicate;
use crate::error::RepoError;

/// What kind of access happened. `Search` is required by P5's search-view audit; included now so no
/// later constraint migration is needed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessAction {
    /// A golden read.
    View,
    /// An export.
    Export,
    /// A field was withheld by the redaction hook (predicate logged, value never).
    Withhold,
    /// A search-view (P5).
    Search,
}

/// One append-only audit entry.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct AccessEntry {
    /// The principal (user/service).
    pub actor: String,
    /// The action.
    pub action: AccessAction,
    /// What was accessed (if applicable).
    pub subject: Option<SubjectRef>,
    /// For `withhold`: WHAT was withheld (predicate only, never the value).
    pub predicate: Option<Predicate>,
    /// The active profile at access time.
    pub policy_profile: PolicyProfile,
    /// When (bound from the injected `Clock`).
    pub at: Timestamp,
}

/// A filter over the audit log.
#[derive(Clone, Debug, Default)]
pub struct AccessFilter {
    /// Restrict to an actor.
    pub actor: Option<String>,
    /// Restrict to an action.
    pub action: Option<AccessAction>,
}

/// The append-only access log (view/export/withhold/search). No update/delete.
#[async_trait]
pub trait AccessLog: Send + Sync {
    /// Append an entry.
    async fn record(&self, tenant: TenantId, entry: AccessEntry) -> Result<(), RepoError>;

    /// Query the log (tenant-scoped).
    async fn query(
        &self,
        tenant: TenantId,
        filter: AccessFilter,
    ) -> Result<Vec<AccessEntry>, RepoError>;
}
