//! `FetchContext` — the per-capture context threaded into `SourceConnector`. It carries the
//! injected DOMAIN determinism ports (`Clock`/`IdGenerator`, so `captured_at`/ids are reproducible
//! in tests) plus the once-resolved `PolitenessDecision`. Not a snapshot value (holds trait
//! objects), so it is not `Serialize` — it is runtime plumbing, not persisted state.

use std::sync::Arc;

use crate::ids::{ScanId, TenantId};
use crate::ports::{Clock, IdGenerator};
use crate::value::politeness::PolitenessDecision;

/// Context handed to every connector `search`/`fetch` call.
#[derive(Clone)]
pub struct FetchContext {
    /// The owning tenant (carried onto every RawMeta/Provenance).
    pub tenant_id: TenantId,
    /// The scan session.
    pub scan_id: ScanId,
    /// Injected clock — `captured_at` comes from here, never `OffsetDateTime::now_utc()`.
    pub clock: Arc<dyn Clock>,
    /// Injected id generator.
    pub ids: Arc<dyn IdGenerator>,
    /// The politeness posture resolved once by `PolicyGate` from the active profile.
    pub politeness: PolitenessDecision,
}
