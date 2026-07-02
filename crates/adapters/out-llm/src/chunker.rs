//! `TiktokenChunker` — o200k_base token budgeting with byte-offset tracking. tiktoken-rs has NO
//! token->byte API, so we split on PARAGRAPH (then char) boundaries ourselves, tracking byte offsets,
//! and use `encode_ordinary().len()` only to COUNT. The o200k_base vocab is embedded (offline-safe).
//! A single `SingleChunker` (whole text as one chunk) is provided for tests that don't need the real
//! tokenizer. Both implement `application::Chunker` (the driven port).

use application::{Chunk, Chunker};
use tiktoken_rs::{CoreBPE, o200k_base_singleton};

/// The trivial one-chunk chunker (whole text, offset 0) — for offline tests + docs known to be small.
pub struct SingleChunker;

impl Chunker for SingleChunker {
    fn plan(&self, full_text: &str) -> Vec<Chunk> {
        if full_text.is_empty() {
            return Vec::new();
        }
        vec![Chunk {
            text: full_text.to_string(),
            global_offset_base: 0,
            token_count: 0,
        }]
    }
}

/// Token-budgeted chunker over the o200k_base tokenizer.
pub struct TiktokenChunker {
    bpe: &'static CoreBPE,
    token_budget: usize,
}

impl TiktokenChunker {
    /// A chunker that keeps each chunk at or under `token_budget` o200k_base tokens.
    #[must_use]
    pub fn new(token_budget: usize) -> Self {
        Self {
            bpe: o200k_base_singleton(),
            token_budget: token_budget.max(1),
        }
    }

    fn count(&self, s: &str) -> usize {
        self.bpe.encode_ordinary(s).len()
    }

    /// Partition `s` into contiguous segments, each ending just after a `\n\n` (the last is the
    /// tail). Concatenating the segments in order reconstructs `s` exactly (no bytes dropped).
    fn segments(s: &str) -> Vec<(usize, usize)> {
        let bytes = s.as_bytes();
        let mut out = Vec::new();
        let mut start = 0usize;
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'\n' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                out.push((start, i + 2));
                start = i + 2;
                i += 2;
            } else {
                i += 1;
            }
        }
        if start < bytes.len() {
            out.push((start, bytes.len()));
        }
        out
    }

    /// Hard-split a single over-budget region `[start,end)` of `full` at char boundaries into pieces
    /// under budget. Never drops bytes.
    fn hard_split(&self, full: &str, start: usize, end: usize, out: &mut Vec<Chunk>) {
        let mut piece_start = start;
        let mut cursor = start;
        for (idx, ch) in full[start..end].char_indices() {
            let abs = start + idx + ch.len_utf8();
            if self.count(&full[piece_start..abs]) > self.token_budget
                && abs - piece_start > ch.len_utf8()
            {
                // Adding this char pushed the piece over budget AND the piece has a prefix, so flush
                // up to `cursor` — the byte where this char STARTS, always a char boundary (never
                // `piece_start + ch.len_utf8()`, which can land mid-char and panic the slice). This
                // char then begins the next piece; a lone over-budget char is not split (can't be).
                out.push(self.chunk(full, piece_start, cursor));
                piece_start = cursor;
            }
            cursor = abs;
        }
        if piece_start < end {
            out.push(self.chunk(full, piece_start, end));
        }
    }

    fn chunk(&self, full: &str, start: usize, end: usize) -> Chunk {
        let text = full[start..end].to_string();
        let token_count = self.count(&text);
        Chunk {
            text,
            global_offset_base: start,
            token_count,
        }
    }
}

impl Chunker for TiktokenChunker {
    fn plan(&self, full_text: &str) -> Vec<Chunk> {
        if full_text.is_empty() {
            return Vec::new();
        }
        // Single-chunk fast path (the common case: the whole doc fits the window).
        if self.count(full_text) <= self.token_budget {
            return vec![self.chunk(full_text, 0, full_text.len())];
        }

        let mut chunks = Vec::new();
        let mut chunk_start: Option<usize> = None;
        let mut chunk_end = 0usize;

        for (seg_start, seg_end) in Self::segments(full_text) {
            let seg = &full_text[seg_start..seg_end];
            // A single segment over budget: flush what we have, then hard-split the segment.
            if self.count(seg) > self.token_budget {
                if let Some(cs) = chunk_start.take() {
                    chunks.push(self.chunk(full_text, cs, chunk_end));
                }
                self.hard_split(full_text, seg_start, seg_end, &mut chunks);
                continue;
            }
            match chunk_start {
                None => {
                    chunk_start = Some(seg_start);
                    chunk_end = seg_end;
                }
                Some(cs) => {
                    if self.count(&full_text[cs..seg_end]) > self.token_budget {
                        chunks.push(self.chunk(full_text, cs, chunk_end));
                        chunk_start = Some(seg_start);
                        chunk_end = seg_end;
                    } else {
                        chunk_end = seg_end;
                    }
                }
            }
        }
        if let Some(cs) = chunk_start {
            chunks.push(self.chunk(full_text, cs, chunk_end));
        }
        chunks
    }
}
