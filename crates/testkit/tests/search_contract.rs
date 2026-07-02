//! The in-memory `SearchIndex` reference store passes the shared contract (the same suite the P5
//! Postgres/tantivy adapters run in slice B, so the fake cannot drift).

use testkit::InMemorySearchIndex;
use testkit::contracts::search_index::search_index_contract;

#[tokio::test]
async fn in_memory_search_index_passes_contract() {
    search_index_contract(&InMemorySearchIndex::new()).await;
}
