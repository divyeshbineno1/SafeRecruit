//! Outbound persistence adapter — the Postgres implementation of the P2 person-graph + access-log
//! ports over one bitemporal assertion ledger. Survivorship, canonical dedupe, and BFS are computed
//! in Rust (reusing P1's pure fns) so this adapter and the in-memory reference store pass the same
//! contract suite byte-for-byte. Queries are runtime-validated by the testcontainers integration
//! suite (a documented departure from the spec's compile-checked macros + `.sqlx` cache — chosen so
//! the workspace builds offline with no cache/DB and the adapter ships working now).

mod access_log;
mod error;
mod extraction_run;
mod mapping;
mod pool;
mod repo;
mod report_version;
mod scan;

pub use access_log::PostgresAccessLog;
pub use extraction_run::PostgresExtractionRepo;
pub use pool::connect;
pub use repo::PostgresPersonGraphRepo;
pub use report_version::PostgresReportRepo;
pub use scan::PostgresScanRepo;
