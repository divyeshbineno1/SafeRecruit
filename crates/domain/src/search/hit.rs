//! Search result value objects (pure). Every hit carries Provenance + Confidence (the always-on §6
//! recording seams). `vector_rank` is a SEPARATE field so a golden projection can OMIT it (ANN is
//! approximate + non-gating). Absence is explicit: `degraded` names why hybrid fell back, `truncated`
//! flags a capped set — never a silent lexical-only or a swallowed cap.

use std::collections::BTreeMap;

use crate::value::confidence::Confidence;
use crate::value::provenance::Provenance;

use super::facet::{FacetKind, FacetValue};
use super::ids::{CanonicalPersonId, DisplayName};
use super::query::Limit;

/// The embedding model name (e.g. "text-embedding-3-large").
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct EmbeddingModel(pub String);

/// A pinned embedding dimension (e.g. 3072). Mixing dimensions in one index is invalid.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct Dimension(pub u32);

/// The embedder's version tag (bumping it mandates a full re-embed). Distinct from P1's numeric
/// `ExtractorVersion` (this is a free-form model/version string).
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct EmbedderVersion(pub String);

/// An injected HNSW `ef_search` (query-time recall/latency knob; default 100).
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct EfSearch(pub u32);

impl Default for EfSearch {
    fn default() -> Self {
        Self(100)
    }
}

/// A dense embedding vector (pure `Vec<f32>`; the adapter narrows to a pgvector `halfvec` at the
/// boundary). Self-validating: never empty.
#[derive(Clone, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub struct Embedding(Vec<f32>);

impl Embedding {
    /// Wrap a non-empty vector.
    pub fn new(values: Vec<f32>) -> Result<Self, crate::error::DomainError> {
        if values.is_empty() {
            return Err(crate::error::DomainError::EmptyEmbedding);
        }
        Ok(Self(values))
    }

    /// The vector's dimension.
    #[must_use]
    pub fn dimension(&self) -> usize {
        self.0.len()
    }

    /// Borrow the raw values.
    #[must_use]
    pub fn as_slice(&self) -> &[f32] {
        &self.0
    }

    /// Consume into the raw vector.
    #[must_use]
    pub fn into_vec(self) -> Vec<f32> {
        self.0
    }
}

/// Why a hybrid search degraded — explicit, never silent. `EmbedderUnavailable`: the query never
/// embedded (429/timeout/5xx/filter). `VectorUnavailable`: it embedded but the vector backend erred.
/// `IndexStale`: at least one hit's document is stale (golden changed, reindex pending).
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DegradedReason {
    /// The vector backend itself errored (post-embed).
    VectorUnavailable,
    /// The embedder could not embed the query.
    EmbedderUnavailable,
    /// A hit's index document is stale.
    IndexStale,
}

/// One ranked, provenance-carrying search hit.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SearchHit {
    /// The canonical person.
    pub canonical_person_id: CanonicalPersonId,
    /// Golden display name, if the person has one.
    pub display: Option<DisplayName>,
    /// Which facet values matched (normalized keys).
    pub matched_facets: BTreeMap<FacetKind, Vec<FacetValue>>,
    /// The verbatim display forms of the matched facets (index-aligned with `matched_facets`).
    pub matched_facet_displays: BTreeMap<FacetKind, Vec<String>>,
    /// 1-based lexical rank, if the lexical signal contributed.
    pub lexical_rank: Option<u32>,
    /// 1-based vector rank — OMITTED from golden-gated snapshots (approximate/non-gating).
    pub vector_rank: Option<u32>,
    /// 1-based fused position (the golden-gated ordinal).
    pub fused_rank: u32,
    /// Provenance refs (§6 recording seam — always populated).
    pub provenance: Vec<Provenance>,
    /// Confidence (§6 recording seam — always populated).
    pub confidence: Confidence,
}

/// The full search response — with an explicit limit/returned/truncated block + degrade marker.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SearchResults {
    /// The ranked hits.
    pub hits: Vec<SearchHit>,
    /// Drill-down counts: kind -> value -> COUNT(DISTINCT person).
    pub facet_counts: BTreeMap<FacetKind, BTreeMap<FacetValue, u64>>,
    /// Why the search degraded, if it did (explicit; absence != clean).
    pub degraded: Option<DegradedReason>,
    /// The requested limit.
    pub limit: Limit,
    /// How many hits were returned.
    pub returned: usize,
    /// Whether more candidates existed than the limit (no silent truncation).
    pub truncated: bool,
}
