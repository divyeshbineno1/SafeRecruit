//! The async DRIVEN search ports (application layer, dyn-safe via `async-trait`) — `SearchIndex`
//! (Postgres FTS + pgvector / tantivy / in-memory fake) and `Embedder` (Azure text-embedding-3-large
//! / fake). `tenant_id` is a REQUIRED typed parameter on every method, so an un-tenant-scoped query is
//! unrepresentable. Errors are ACL-flattened (`Backend(String)`) — no sqlx/tantivy/async-openai type
//! leaks inward. All output maps are `BTreeMap` (deterministic). Only the PURE value objects these
//! ports use live in `crates/domain`.

use std::collections::BTreeMap;

use async_trait::async_trait;
use domain::{
    AssertionId, CanonicalPersonId, Confidence, Dimension, DisplayName, EfSearch, EmbedderVersion,
    Embedding, EmbeddingModel, FacetFilter, FacetKind, FacetValue, Limit, Provenance, QueryText,
    Sha256Digest, TenantId, Timestamp,
};

/// Re-exported so callers can `use application::SearchQuery` (the P5 `search::SearchQuery`, distinct
/// from P3's acquisition `SearchQuery` which is not re-exported at the domain root).
pub use domain::search::SearchQuery;

/// A lexical query PLUS its intersective facet constraint, so the adapter applies the
/// OR-within-kind/AND-across-kind filter inside ONE tenant-scoped statement in every mode.
#[derive(Clone, Debug, PartialEq)]
pub struct LexicalQuery {
    /// Optional keyword text (`websearch_to_tsquery`).
    pub text: Option<QueryText>,
    /// The intersective facet constraint (may be empty).
    pub facets: FacetFilter,
}

/// A lexical hit with its 1-based deterministic rank.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LexicalHit {
    /// The canonical person.
    pub id: CanonicalPersonId,
    /// 1-based rank (ts_rank_cd DESC, id ASC).
    pub rank: u32,
}

/// An approximate vector hit with its 1-based rank (NON-GATING).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VectorHit {
    /// The canonical person.
    pub id: CanonicalPersonId,
    /// 1-based ANN rank.
    pub rank: u32,
}

/// A facet value + its verbatim display + whether it is redaction-flagged (mirrored from the golden
/// datum AT REINDEX TIME, so masking is decided over the cache without a live golden re-read).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FacetHit {
    /// The normalized key.
    pub value: FacetValue,
    /// The verbatim display form.
    pub display: String,
    /// Whether Enforce should mask this facet.
    pub redaction_flag: bool,
}

/// One facet row to persist for a document.
#[derive(Clone, Debug, PartialEq)]
pub struct DocFacet {
    /// The facet dimension.
    pub kind: FacetKind,
    /// The normalized key.
    pub value: FacetValue,
    /// The verbatim display.
    pub display: String,
    /// The datum confidence (double precision — 1e-6 grid preserved).
    pub confidence: Confidence,
    /// Provenance ref back to the P2 assertion.
    pub assertion_id: AssertionId,
    /// Provenance (recording seam).
    pub provenance: Provenance,
    /// Whether Enforce masks this facet.
    pub redaction_flag: bool,
}

/// A rebuildable document to upsert (drives both `search_document` and `search_facet`).
#[derive(Clone, Debug, PartialEq)]
pub struct SearchDocument {
    /// Owning tenant.
    pub tenant_id: TenantId,
    /// The canonical person.
    pub canonical_person_id: CanonicalPersonId,
    /// Golden display name, if any.
    pub display: Option<DisplayName>,
    /// The byte-exact concatenated golden text (for the tsvector).
    pub body_text: String,
    /// The facet rows.
    pub facets: Vec<DocFacet>,
    /// sha256 over the BTreeMap-ordered golden tuples feeding this doc.
    pub golden_fingerprint: Sha256Digest,
    /// The tsvector language config (default "simple").
    pub lang: String,
    /// Build time (injected Clock).
    pub built_at: Timestamp,
}

/// A stored embedding (all four provenance fields round-trip losslessly).
#[derive(Clone, Debug, PartialEq)]
pub struct StoredEmbedding {
    /// Owning tenant.
    pub tenant_id: TenantId,
    /// The canonical person.
    pub canonical_person_id: CanonicalPersonId,
    /// The model.
    pub model: EmbeddingModel,
    /// The pinned dimension.
    pub dimension: Dimension,
    /// The embedder version.
    pub extractor_version: EmbedderVersion,
    /// sha256 of the exact embed input text.
    pub input_sha256: Sha256Digest,
    /// The vector.
    pub embedding: Embedding,
    /// Embed time (injected Clock).
    pub embedded_at: Timestamp,
}

/// The provenance-carrying row returned by `hydrate_hits` for one person.
#[derive(Clone, Debug, PartialEq)]
pub struct HitRow {
    /// Golden display name.
    pub display: Option<DisplayName>,
    /// Facets by kind (value + display + redaction flag).
    pub facets: BTreeMap<FacetKind, Vec<FacetHit>>,
    /// Provenance refs (recording seam — always populated).
    pub provenance: Vec<Provenance>,
    /// Confidence (recording seam — always populated).
    pub confidence: Confidence,
    /// Whether the document is stale (golden changed, reindex pending).
    pub is_stale: bool,
}

/// The durable, tenant-scoped hybrid search index (a rebuildable cache over golden datums).
#[async_trait]
pub trait SearchIndex: Send + Sync {
    /// Deterministic lexical (+ intersective facet) search. `LIMIT+1`-style truncation detection is
    /// the caller's job via the returned length vs `limit`.
    async fn lexical_search(
        &self,
        tenant: TenantId,
        q: &LexicalQuery,
        limit: Limit,
    ) -> Result<Vec<LexicalHit>, SearchError>;

    /// Approximate ANN search (HNSW). NON-GATING — order is not deterministic.
    async fn vector_search(
        &self,
        tenant: TenantId,
        emb: &Embedding,
        limit: Limit,
        ef: EfSearch,
    ) -> Result<Vec<VectorHit>, SearchError>;

    /// The facet candidate set (SELECT DISTINCT person) for an intersective filter.
    async fn facet_filter(
        &self,
        tenant: TenantId,
        f: &FacetFilter,
        limit: Limit,
    ) -> Result<Vec<CandidateId>, SearchError>;

    /// Drill-down counts: kind -> value -> COUNT(DISTINCT person), over the base query's candidates.
    async fn facet_counts(
        &self,
        tenant: TenantId,
        base: &LexicalQuery,
    ) -> Result<BTreeMap<FacetKind, BTreeMap<FacetValue, u64>>, SearchError>;

    /// Upsert a rebuilt document + its facets (the rebuild seam).
    async fn upsert_document(&self, doc: &SearchDocument) -> Result<(), SearchError>;

    /// Upsert an embedding (dimension pinned; mixing dims is rejected).
    async fn upsert_embedding(&self, e: &StoredEmbedding) -> Result<(), SearchError>;

    /// The stored index state for a person (`None` if not indexed) — the `golden_fingerprint` lets
    /// `reindex_person` short-circuit an unchanged golden, and `embedding_input_sha` lets it skip a
    /// re-embed when the embed-input text is unchanged (cost-aware idempotency).
    async fn index_state(
        &self,
        tenant: TenantId,
        id: CanonicalPersonId,
    ) -> Result<Option<IndexState>, SearchError>;

    /// Mark a person's document stale (golden changed, reindex pending).
    async fn mark_stale(&self, tenant: TenantId, id: CanonicalPersonId) -> Result<(), SearchError>;

    /// Hydrate hits with provenance + confidence + facets + staleness.
    async fn hydrate_hits(
        &self,
        tenant: TenantId,
        ids: &[CanonicalPersonId],
    ) -> Result<BTreeMap<CanonicalPersonId, HitRow>, SearchError>;
}

/// A facet candidate id (a canonical person matching a facet filter).
pub type CandidateId = CanonicalPersonId;

/// The stored freshness state for one indexed person (drives idempotent reindex).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IndexState {
    /// The document's golden fingerprint (unchanged => nothing to rebuild).
    pub golden_fingerprint: Sha256Digest,
    /// The stored embedding's input hash, if an embedding exists (unchanged => skip re-embed).
    pub embedding_input_sha: Option<Sha256Digest>,
}

/// A search backend failure (ACL-flattened — no infra type crosses inward).
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SearchError {
    /// A cross-tenant scope violation (defensive; should be unrepresentable).
    #[error("tenant scope violation")]
    TenantScope,
    /// The index is unavailable/unreachable.
    #[error("index unavailable: {0}")]
    Unavailable(String),
    /// A stale index for a person.
    #[error("stale index for {0:?}")]
    Stale(CanonicalPersonId),
    /// A backend error, Display'd to a String at the adapter boundary (never `#[from] sqlx::Error`).
    #[error("backend error: {0}")]
    Backend(String),
}

/// The embedding boundary (Azure text-embedding-3-large / fake).
#[async_trait]
pub trait Embedder: Send + Sync {
    /// The model name (recorded on every embedding).
    fn model(&self) -> &EmbeddingModel;
    /// The pinned dimension (never mixed in one index).
    fn dimension(&self) -> Dimension;
    /// The embedder version (bump => full re-embed).
    fn extractor_version(&self) -> &EmbedderVersion;
    /// Embed `text`. A transient failure is `Unavailable` (degrade, never panic); a wrong dimension is
    /// `DimensionMismatch`.
    async fn embed(&self, text: &str) -> Result<Embedding, EmbedError>;
}

/// An embedding failure.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EmbedError {
    /// 429/timeout/5xx/content-filter/malformed — degrade to lexical, never panic.
    #[error("embedder unavailable")]
    Unavailable,
    /// The model returned the wrong dimension (dimension pinning enforced).
    #[error("dimension mismatch: expected {expected}, got {got}")]
    DimensionMismatch {
        /// The pinned dimension.
        expected: usize,
        /// What the model returned.
        got: usize,
    },
}
