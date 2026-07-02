//! The `ExtractionRepo` port — durable, tenant-scoped, IDEMPOTENT persistence of one LLM extraction
//! run + its span-grounded datums/edges/residual, as a single bitemporal unit of work. Owned by P4
//! (distinct from P2's `PersonGraphRepo`, which persists individual datums): an extraction is a
//! versioned PROJECTION keyed by a `drift_key`, so a re-run with an identical key is a no-op and a
//! version bump supersedes prior beliefs via `tx_to`. Both the Postgres adapter and the in-memory
//! reference store implement it and are proven interchangeable by one shared contract suite.

use async_trait::async_trait;
use domain::{
    Coverage, Datum, DriftProvenance, Edge, EnrichmentStop, ExtractionRunId, Provenance,
    Sha256Digest, SpanVerdict, TenantId,
};

use crate::error::RepoError;

/// The `extraction_run` row: the drift fingerprint + coverage + stop reason for one run. The
/// `drift_key` (idempotency key) is computed ADAPTER-SIDE from these fields (`sha2` stays out of the
/// application layer), COALESCING a `None` `drift.model_version` to a sentinel so reasoning-model
/// runs still dedupe under `UNIQUE(tenant_id, drift_key)`.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct ExtractionRunRecord {
    /// The run id (UUIDv7, minted by the pipeline's `IdGenerator`).
    pub run_id: ExtractionRunId,
    /// Content address of the raw blob this run projected.
    pub raw_sha256: Sha256Digest,
    /// Content address of the normalized `full_text` the spans index into.
    pub full_text_sha256: Sha256Digest,
    /// The model/prompt/schema/deployment fingerprint (drives the drift key + is JOINed per datum).
    pub drift: DriftProvenance,
    /// The self-reported + computed coverage of the run.
    pub coverage: Coverage,
    /// The explicit stop reason, if the run did not complete clean (`None` == clean).
    pub stopped: Option<EnrichmentStop>,
    /// The base provenance -> the single `source` row the run + all its datums reference.
    pub provenance: Provenance,
}

/// A datum plus the byte-verify verdict recorded on its `assertion.span_verdict` column.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct RunDatum {
    /// The span-grounded domain datum (carries `source_span`, subject, value, confidence, polarity).
    pub datum: Datum,
    /// How its quote verified against `full_text`.
    pub verdict: SpanVerdict,
}

/// An edge plus its byte-verify verdict.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct RunEdge {
    /// The span-grounded domain edge.
    pub edge: Edge,
    /// How its quote verified against `full_text`.
    pub verdict: SpanVerdict,
}

/// The outcome of a persist: the canonical run id + whether anything was newly inserted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct PersistOutcome {
    /// The run id (the caller's on insert; the PRE-EXISTING run's on an idempotent hit).
    pub run_id: ExtractionRunId,
    /// `false` when the `drift_key` already existed and nothing new was written (idempotent re-run).
    pub inserted: bool,
}

/// Durable, idempotent persistence of extraction runs.
#[async_trait]
pub trait ExtractionRepo: Send + Sync {
    /// Persist a run + its datums/edges/residual in ONE transaction. If the run's `drift_key` already
    /// exists for `tenant`, this is idempotent: it writes NOTHING and returns the existing `run_id`
    /// with `inserted: false`. Otherwise it inserts the run and its datums (with `run_id`,
    /// `source_span_json`, `span_verdict`), edges, and residual spans, recomputing survivorship.
    async fn persist_extraction(
        &self,
        tenant: TenantId,
        run: &ExtractionRunRecord,
        datums: &[RunDatum],
        edges: &[RunEdge],
        residual: &[domain::Residual],
    ) -> Result<PersistOutcome, RepoError>;
}
