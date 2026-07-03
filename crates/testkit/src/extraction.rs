//! `InMemoryExtractionRepo` — the offline reference `ExtractionRepo` for the golden + example. Mirrors
//! the Postgres adapter's idempotency semantics: a run whose COALESCE'd drift key (a `None`
//! model_version folded to `<none>`) already exists returns the existing run id with `inserted:
//! false` and persists nothing. Datums/edges/residual are held for optional inspection but the fake
//! never writes a person-graph — like `PostgresExtractionRepo::run_only`, and like the P6 live-scan
//! path where the SCAN owns the per-(scan,node) person-graph write.

use std::collections::BTreeMap;
use std::sync::Mutex;

use application::{
    ExtractionRepo, ExtractionRunRecord, PersistOutcome, RepoError, RunDatum, RunEdge,
};
use async_trait::async_trait;
use domain::{ExtractionRunId, Residual, TenantId};

/// An in-memory idempotent extraction-run recorder (run ledger only — no graph side effects).
#[derive(Default)]
pub struct InMemoryExtractionRepo {
    runs: Mutex<BTreeMap<(uuid::Uuid, String), ExtractionRunId>>,
}

impl InMemoryExtractionRepo {
    /// A fresh empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The number of distinct persisted runs (for test assertions).
    #[must_use]
    pub fn run_count(&self) -> usize {
        self.runs.lock().expect("lock").len()
    }

    fn drift_key(tenant: TenantId, run: &ExtractionRunRecord) -> (uuid::Uuid, String) {
        (
            tenant.0,
            format!(
                "{}|{}|{}|{}|{}",
                run.raw_sha256.to_hex(),
                run.full_text_sha256.to_hex(),
                run.drift.prompt_sha256.to_hex(),
                run.drift.schema_sha256.to_hex(),
                run.drift
                    .model_version
                    .clone()
                    .unwrap_or_else(|| "<none>".to_string()),
            ),
        )
    }
}

#[async_trait]
impl ExtractionRepo for InMemoryExtractionRepo {
    async fn persist_extraction(
        &self,
        tenant: TenantId,
        run: &ExtractionRunRecord,
        _datums: &[RunDatum],
        _edges: &[RunEdge],
        _residual: &[Residual],
    ) -> Result<PersistOutcome, RepoError> {
        let key = Self::drift_key(tenant, run);
        let mut runs = self.runs.lock().expect("lock");
        if let Some(&existing) = runs.get(&key) {
            return Ok(PersistOutcome {
                run_id: existing,
                inserted: false,
            });
        }
        runs.insert(key, run.run_id);
        Ok(PersistOutcome {
            run_id: run.run_id,
            inserted: true,
        })
    }
}
