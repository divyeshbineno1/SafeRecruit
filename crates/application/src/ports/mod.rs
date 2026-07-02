//! Async DRIVEN ports (repositories, connectors, ...). These live in the application layer (via
//! `async-trait`), NEVER in the pure domain — so the domain dep allowlist stays the six sync crates
//! and `cargo xtask check-deps` fails on any `async-trait`-in-domain edge. P2 defines the first two:
//! `PersonGraphRepo` and `AccessLog`.

pub mod access_log;
pub mod person_graph;

// P3 acquisition ports (SourceConnector Strategy + RawStore) + their typed errors.
pub mod acquisition_errors;
pub mod raw_store;
pub mod source_connector;

// P4 LLM extraction ports (the fakeable Azure boundary + chunker + stage + run persistence).
pub mod chunker;
pub mod enrichment_stage;
pub mod extraction_repo;
pub mod llm;

// P5 search ports (async SearchIndex + Embedder).
pub mod search;

// P6 API/SSE ports (ordered event stream + durable scan/report records).
pub mod event_bus;
pub mod report_repo;
pub mod scan_repo;

pub use access_log::{AccessAction, AccessEntry, AccessFilter, AccessLog};
pub use person_graph::{
    Assertion, GoldenDatum, NeighborNode, Neighborhood, PersonGraphRepo, Predicate,
};

pub use acquisition_errors::{AcquisitionError, RawStoreError};
pub use chunker::{Chunk, Chunker};
pub use enrichment_stage::EnrichmentStage;
pub use extraction_repo::{ExtractionRepo, ExtractionRunRecord, PersistOutcome, RunDatum, RunEdge};
pub use llm::{ChunkContext, EnricherError, LLMEnricher};
pub use raw_store::RawStore;
pub use search::{
    CandidateId, DocFacet, EmbedError, Embedder, FacetHit, HitRow, IndexState, LexicalHit,
    LexicalQuery, SearchDocument, SearchError, SearchIndex, SearchQuery, StoredEmbedding,
    VectorHit,
};
pub use source_connector::SourceConnector;

pub use event_bus::{EventBus, EventBusError, EventStream, Seq, Sequenced};
pub use report_repo::{ReportRepo, ReportVersion};
pub use scan_repo::{ListScansQuery, ScanRecord, ScanRepo, ScanStatus};
