//! Shared port contract suites (run against the real impl AND a fake).

pub mod access_log;
pub mod event_bus;
pub mod expansion_policy;
pub mod identity_scorer;
pub mod person_graph;
pub mod report_repo;
pub mod scan_repo;
// P3 acquisition contracts.
pub mod raw_store;
pub mod source_connector;
// P4 enrichment contract.
pub mod llm_enricher;
pub mod search_index;
