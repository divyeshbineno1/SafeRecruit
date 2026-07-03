//! Application layer: use-cases + the composition seams they need.
//!
//! Holds the `PolicyGate` strategy (over the DOMAIN `PolicyProfile`), the figment config loader,
//! the boot guard, and the production seam impls (`platform`). Async **driven** ports (repos,
//! connectors, LLM, search) land here in later phases under `src/ports`; none exist yet in P0.

pub mod acquisition;
pub mod actor;
pub mod config;
pub mod contract;
pub mod enrichment;
pub mod error;
pub mod materialize;
pub mod platform;
pub mod policy;
pub mod ports;
pub mod report_service;
pub mod scan_service;
pub mod search_service;

pub use config::{
    AppConfig, ConfigError, ConfigSource, base_figment, load_config, load_config_from, provenance,
    resolve_profile,
};
pub use error::{AppError, EnrichmentError, RepoError};
pub use platform::{SeededRng, SystemClock, UuidV7IdGenerator};
pub use policy::boot_guard::{
    BootContext, BootGuardError, DataClassification, DatastoreDescriptor, HostClass,
};
pub use policy::gate::{PolicyGate, ProfileGate};
pub use policy::profile::{Decision, RailSettings, RailState, RecordingSeams, RedactionMode};
pub use policy::redaction::{DatumRedaction, TextRedaction, Withheld};
pub use ports::{
    AccessAction, AccessEntry, AccessFilter, AccessLog, AcquisitionError, Assertion, Chunk,
    ChunkContext, Chunker, EnricherError, EnrichmentStage, ExtractionRepo, ExtractionRunRecord,
    GoldenDatum, LLMEnricher, NeighborNode, Neighborhood, PersistOutcome, PersonGraphRepo,
    Predicate, RawStore, RawStoreError, RunDatum, RunEdge, SourceConnector,
};

pub use acquisition::{CaptureSummary, ScanReport, UnavailableSummary, run_scan};
pub use actor::Actor;
pub use enrichment::normalized::NormalizedGraph;
pub use enrichment::{
    EnrichmentInput, EnrichmentOutcome, EnrichmentPipeline, EnrichmentRunCtx, PipelineConfig,
    ResolvedEntity,
};
pub use ports::{
    CandidateId, DocFacet, EmbedError, Embedder, FacetHit, HitRow, IndexState, LexicalHit,
    LexicalQuery, SearchDocument, SearchError, SearchIndex, SearchQuery, StoredEmbedding,
    VectorHit,
};
pub use search_service::{GoldenPersonView, ReindexOutcome, SearchService};

// P6 API/SSE surface: event stream + scan/report records, the shared graph contract, the scan +
// report orchestrators.
pub use contract::{
    DatumContract, EdgeContract, GraphContract, GraphView, GraphViewNode, NodeContract, ReportRef,
    project_datums, render_graph_contract,
};
pub use materialize::{
    AcquisitionMaterializer, GraphMaterializer, MaterializeConfig, MaterializeCtx,
    NodeMaterializer, PipelineParts, RootResolution,
};
pub use ports::{
    EventBus, EventBusError, EventStream, ListScansQuery, ReportRepo, ReportVersion, ScanRecord,
    ScanRepo, ScanStatus, Seq, Sequenced,
};
pub use report_service::{RenderedReport, ReportService};
pub use scan_service::{MAX_DEPTH, ScanCommand, ScanError, ScanService};

// Re-export the domain profile so later specs' `application::PolicyProfile` call-sites compile.
pub use domain::{PolicyProfile, PolicyProfileId};
