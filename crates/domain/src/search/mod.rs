//! P5 search domain: pure, sync value objects + the deterministic `rrf_fuse` fusion and
//! `normalize_facet` normalization. No async, no I/O — the async `SearchIndex`/`Embedder` driven
//! ports live in `crates/application` (like P3's connectors / P6's EventBus), so the domain dep
//! allowlist `{serde, thiserror, uuid, time, indexmap, rand}` is untouched. Determinism is the whole
//! point: RRF fuses RANK POSITIONS (never engine floats), all output maps are `BTreeMap`, and the
//! vector signal is carried in a separate field so goldens can exclude the approximate ANN order.

pub mod facet;
pub mod hit;
pub mod ids;
pub mod query;
pub mod rrf;

pub use facet::{FacetFilter, FacetKind, FacetValue, normalize_facet};
pub use hit::{
    DegradedReason, Dimension, EfSearch, EmbedderVersion, Embedding, EmbeddingModel, SearchHit,
    SearchResults,
};
pub use ids::{CanonicalPersonId, DisplayName};
pub use query::{Limit, QueryText, SearchMode, SearchQuery};
pub use rrf::{FusedHit, OrderedScore, RankSignal, RankedItem, RankedList, RrfK, rrf_fuse};
