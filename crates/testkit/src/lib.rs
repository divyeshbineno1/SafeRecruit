//! Test kit: deterministic fakes, canonical serialization, Object-Mother builders/fixtures, and
//! shared port-contract suites that BOTH the fake and the real impl must pass (so fakes can't drift
//! from reality). Consumed as a dev-dependency across the workspace.

pub mod acquisition; // P3 in-memory RawStore + FakeSourceConnector
pub mod builders;
pub mod canonical;
pub mod contract; // P0 seam contracts (clock/id/rng/policy-gate)
pub mod contracts; // P1 pure-port contracts (identity scorer / expansion policy)
pub mod domain_fakes;
pub mod enrichment; // P4 FakeEnricher + span-grounded fixtures
pub mod events; // P6 RecordingEventBus fake
pub mod extraction; // P4 in-memory ExtractionRepo reference store
pub mod fakes;
pub mod fixtures;
pub mod persistence; // P2 in-memory PersonGraphRepo/AccessLog reference store
pub mod scan_store; // P6 in-memory ScanRepo/ReportRepo reference stores
pub mod seams;
pub mod search; // P5 in-memory SearchIndex + FakeEmbedder

pub use acquisition::{
    CandidateSpec, FakeSourceConnector, InMemoryRawStore, ScriptedConnector, ScriptedPage,
    sha256_digest,
};
pub use builders::{DatumBuilder, Mint, PersonBuilder, sample_provenance};
pub use canonical::canonical_json;
pub use domain_fakes::{FakeExpansionPolicy, FakeScorer};
pub use enrichment::{
    ADA_FULL_TEXT, FakeChunker, FakeEnricher, ada_pass_a, ada_pass_b, sample_drift, sample_pass_a,
};
pub use events::RecordingEventBus;
pub use extraction::InMemoryExtractionRepo;
pub use fakes::FakePolicyGate;
pub use fixtures::AdaFixture;
pub use persistence::{InMemoryAccessLog, InMemoryPersonGraphRepo};
pub use scan_store::{InMemoryReportRepo, InMemoryScanRepo};
pub use seams::{SeededRng, SeqIdGenerator, TestClock};
pub use search::{FailingEmbedder, FakeEmbedder, InMemorySearchIndex};
