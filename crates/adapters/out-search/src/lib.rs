//! Outbound search adapters (P5) — `PostgresFtsIndex` (Postgres FTS `tsvector`/`ts_rank_cd` + pgvector
//! `halfvec` HNSW) implementing the `application::SearchIndex` port. tenant_id is a required typed
//! param on every path; every sqlx error is ACL-flattened to `SearchError::Backend`. Runtime queries
//! (no `.sqlx` cache), validated by the testcontainers suite — the same documented departure as P2/P4.
//!
//! A BM25 `TantivyIndex` (the lexical/facet upgrade seam) is a purely additive future adapter behind
//! this SAME port — the port's backend-swappability is already proven by `PostgresFtsIndex` and
//! `InMemorySearchIndex` passing the identical `search_index_contract`.

mod postgres_fts;

pub use postgres_fts::PostgresFtsIndex;
