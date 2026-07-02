//! The `Chunker` port — splits a byte-offset-addressable `full_text` into token-budgeted chunks,
//! each carrying its GLOBAL BYTE offset so the pipeline can `rebase_span` chunk-relative spans back
//! to `full_text` coordinates. A driven port: the real `TiktokenChunker` (o200k_base) lives in
//! out-llm; a single-chunk fake lives in testkit. SYNC (token counting is CPU, not I/O), so it needs
//! no `async-trait` — but it still lives in the application layer because its real impl pulls
//! `tiktoken-rs`, which the domain allowlist forbids.

/// One planned chunk of `full_text`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Chunk {
    /// The chunk substring.
    pub text: String,
    /// The BYTE offset of `text` within the original `full_text` — the base for `rebase_span`.
    pub global_offset_base: usize,
    /// The o200k_base token count of `text` (`<= budget`).
    pub token_count: usize,
}

/// Plans token-budgeted chunks over a `full_text`.
pub trait Chunker: Send + Sync {
    /// Plan chunks. The concatenation of chunk texts in offset order MUST reconstruct `full_text`
    /// with no gap or overlap — never silently drop a tail ("absence != clean"). A document under
    /// budget yields exactly one chunk with `global_offset_base == 0`.
    fn plan(&self, full_text: &str) -> Vec<Chunk>;
}
