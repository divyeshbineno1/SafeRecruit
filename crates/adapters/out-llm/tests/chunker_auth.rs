//! `TiktokenChunker` byte-offset partitioning (single-chunk fast path, forced multi-chunk, hard-split
//! of an over-budget paragraph — all lossless + contiguous so `rebase_span` is correct) and
//! `EntraTokenCache` expiry behavior (cached within skew; exactly one refresh after expiry) under an
//! injected clock.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use application::Chunker;
use async_trait::async_trait;
use out_llm::credential::{AuthError, BearerToken, CredentialProvider};
use out_llm::{EntraTokenCache, TiktokenChunker};
use testkit::TestClock;
use time::macros::datetime;

#[test]
fn single_chunk_fast_path() {
    let text = "Ada Lovelace was a mathematician.";
    let chunks = TiktokenChunker::new(1000).plan(text);
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].global_offset_base, 0);
    assert_eq!(chunks[0].text, text);
}

#[test]
fn empty_text_yields_no_chunks() {
    assert!(TiktokenChunker::new(100).plan("").is_empty());
}

/// Concatenating chunk texts in offset order MUST reconstruct the original (no bytes dropped), each
/// chunk indexes its own bytes at `global_offset_base` (rebasing correctness), and stays under budget.
fn assert_lossless_partition(text: &str, chunker: &TiktokenChunker, budget: usize) -> usize {
    let chunks = chunker.plan(text);
    let mut rebuilt = String::new();
    let mut offset = 0usize;
    for c in &chunks {
        assert_eq!(c.global_offset_base, offset, "chunks are contiguous");
        assert_eq!(
            &text[c.global_offset_base..c.global_offset_base + c.text.len()],
            c.text,
            "chunk indexes its own bytes"
        );
        assert!(
            c.token_count <= budget,
            "chunk over budget: {}",
            c.token_count
        );
        rebuilt.push_str(&c.text);
        offset += c.text.len();
    }
    assert_eq!(rebuilt, text, "lossless partition");
    chunks.len()
}

#[test]
fn forced_multi_chunk_by_paragraph() {
    let text = (0..8)
        .map(|i| format!("Paragraph {i} mentions Ada Lovelace and mathematics."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let budget = 12;
    let n = assert_lossless_partition(&text, &TiktokenChunker::new(budget), budget);
    assert!(
        n >= 2,
        "a small budget must force multiple chunks (got {n})"
    );
}

#[test]
fn hard_split_of_a_single_long_paragraph() {
    let text = "word ".repeat(80); // one paragraph, no \n\n boundary to split on
    let budget = 10;
    let n = assert_lossless_partition(&text, &TiktokenChunker::new(budget), budget);
    assert!(
        n >= 2,
        "an over-budget paragraph must be hard-split (got {n})"
    );
}

#[test]
fn hard_split_multibyte_never_panics() {
    // Regression: a tiny budget that forces a mid-multibyte hard-split must slice only at char
    // boundaries (never panic) and stay lossless + contiguous.
    for text in ["a😀", "😀😀😀", "नमस्ते", "aनbमc😀d", "word 😀 word 😀 word"]
    {
        for budget in [1usize, 2, 3] {
            let chunks = TiktokenChunker::new(budget).plan(text);
            let rebuilt: String = chunks.iter().map(|c| c.text.as_str()).collect();
            assert_eq!(rebuilt, *text, "lossless @budget {budget} for {text:?}");
            let mut offset = 0usize;
            for c in &chunks {
                assert_eq!(c.global_offset_base, offset, "contiguous");
                offset += c.text.len();
            }
        }
    }
}

/// A credential that counts how many times it is actually fetched.
struct CountingCred {
    calls: AtomicUsize,
    expiry: time::OffsetDateTime,
}

#[async_trait]
impl CredentialProvider for CountingCred {
    async fn fetch(&self, _scope: &str) -> Result<BearerToken, AuthError> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(BearerToken {
            token: format!("tok{n}"),
            expires_on: self.expiry,
        })
    }
}

#[tokio::test]
async fn token_cache_serves_cached_then_refreshes_after_expiry() {
    let clock = Arc::new(TestClock::fixed(datetime!(2020-01-01 0:00 UTC)));
    let cred = Arc::new(CountingCred {
        calls: AtomicUsize::new(0),
        expiry: datetime!(2020-01-01 1:00 UTC),
    });
    let cache = EntraTokenCache::new(cred.clone(), "scope", clock.clone());

    let a = cache.bearer().await.expect("first bearer");
    let b = cache.bearer().await.expect("second bearer");
    assert_eq!(a, b, "a second call within skew reuses the cached token");
    assert_eq!(
        cred.calls.load(Ordering::SeqCst),
        1,
        "only one fetch within skew"
    );

    // Advance past expiry -> exactly one refresh.
    clock.advance(time::Duration::hours(1));
    let c = cache.bearer().await.expect("refreshed bearer");
    assert_eq!(
        cred.calls.load(Ordering::SeqCst),
        2,
        "refreshed once after expiry"
    );
    assert_ne!(a, c, "the refreshed token differs");
}
