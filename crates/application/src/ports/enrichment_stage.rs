//! The `EnrichmentStage` async DRIVEN port — the post-extraction extensibility seam (Pipeline /
//! Chain of Responsibility). The three LLM passes plus span-verify/rebase/dedup/coverage are
//! pipeline-owned; ADDITIONAL stages (employment-timeline, reference-verify, toxicity-scoring) that
//! only READ + refine the accumulated datums implement this trait and run after the core passes
//! WITHOUT editing the core (`AGENTS §5`). None ship in P4 — the seam is proven by a no-op stage in
//! tests. Lives in the application layer (dyn-safe via `async-trait`), like every driven port.

use async_trait::async_trait;

use crate::enrichment::EnrichmentRunCtx;
use crate::error::EnrichmentError;

/// A post-extraction refinement stage over the accumulating run context.
#[async_trait]
pub trait EnrichmentStage: Send + Sync {
    /// A stable stage name (for tracing/metrics).
    fn name(&self) -> &'static str;

    /// Apply the stage to the run context. Must be deterministic; may add/adjust datums/edges but
    /// must not perform blocking I/O outside its own injected ports.
    async fn apply(&self, ctx: &mut EnrichmentRunCtx) -> Result<(), EnrichmentError>;
}
