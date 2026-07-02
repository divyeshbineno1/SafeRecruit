//! Outbound raw-capture store adapter (P3 slice B). A filesystem, content-addressed (sha256),
//! write-once RawStore + the byte-offset `full_text` normalization utilities. The domain never sees
//! `std::fs`/dom_smoothie/encoding_rs; only domain value objects cross the boundary. Validated by
//! the SAME `raw_store_contract` the in-memory reference store passes.

mod fs_store;
pub mod full_text;

pub use fs_store::FsRawStore;
pub use full_text::{decode, normalize, sha256};
