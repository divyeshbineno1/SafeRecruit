//! P5 search fakes: `InMemorySearchIndex` (BTreeMap-backed; deterministic lexical rank by token
//! overlap, facet filter, provenance hydration, tenant isolation) + `FakeEmbedder` (a deterministic
//! seeded pseudo-vector). Both pass the SAME `search_index_contract` the Postgres/tantivy adapters do,
//! so the fakes cannot drift.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use application::{
    DocFacet, EmbedError, Embedder, FacetHit, HitRow, IndexState, LexicalHit, LexicalQuery,
    SearchDocument, SearchError, SearchIndex, StoredEmbedding, VectorHit,
};
use async_trait::async_trait;
use domain::{
    CanonicalPersonId, Confidence, Dimension, DisplayName, EfSearch, EmbedderVersion, Embedding,
    EmbeddingModel, FacetFilter, FacetKind, FacetValue, Limit, Provenance, Sha256Digest, TenantId,
};
use uuid::Uuid;

struct StoredDoc {
    display: Option<DisplayName>,
    body_text: String,
    facets: Vec<DocFacet>,
    golden_fingerprint: Sha256Digest,
    is_stale: bool,
}

struct StoredVec {
    input_sha: Sha256Digest,
    embedding: Vec<f32>,
}

/// A deterministic in-memory `SearchIndex` reference store.
#[derive(Default)]
pub struct InMemorySearchIndex {
    docs: Mutex<BTreeMap<(Uuid, Uuid), StoredDoc>>,
    embs: Mutex<BTreeMap<(Uuid, Uuid), StoredVec>>,
}

impl InMemorySearchIndex {
    /// A fresh empty index.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

fn key(tenant: TenantId, id: CanonicalPersonId) -> (Uuid, Uuid) {
    (tenant.0, id.as_uuid())
}

fn doc_facet_map(facets: &[DocFacet]) -> BTreeMap<FacetKind, Vec<FacetValue>> {
    let mut m: BTreeMap<FacetKind, Vec<FacetValue>> = BTreeMap::new();
    for f in facets {
        m.entry(f.kind).or_default().push(f.value.clone());
    }
    m
}

/// Token-overlap count: how many of the query's lowercased words appear in `body`.
fn overlap(body: &str, text: &str) -> u32 {
    let body_tokens: BTreeSet<String> = body.split_whitespace().map(str::to_lowercase).collect();
    text.split_whitespace()
        .map(str::to_lowercase)
        .filter(|w| body_tokens.contains(w))
        .count() as u32
}

/// The person's overall confidence = the max facet confidence (or `certain` if none).
fn row_confidence(facets: &[DocFacet]) -> Confidence {
    facets
        .iter()
        .map(|f| f.confidence)
        .max()
        .unwrap_or_else(Confidence::certain)
}

fn row_provenance(facets: &[DocFacet]) -> Vec<Provenance> {
    facets.iter().map(|f| f.provenance.clone()).collect()
}

#[async_trait]
impl SearchIndex for InMemorySearchIndex {
    async fn lexical_search(
        &self,
        tenant: TenantId,
        q: &LexicalQuery,
        limit: Limit,
    ) -> Result<Vec<LexicalHit>, SearchError> {
        let docs = self.docs.lock().expect("lock");
        let mut scored: Vec<(u32, CanonicalPersonId)> = docs
            .iter()
            .filter(|((t, _), _)| *t == tenant.0)
            .filter(|(_, d)| q.facets.is_empty() || q.facets.matches(&doc_facet_map(&d.facets)))
            .map(|((_, p), d)| {
                let ov = q
                    .text
                    .as_ref()
                    .map_or(0, |t| overlap(&d.body_text, t.as_str()));
                (ov, CanonicalPersonId(domain::PersonId(*p)))
            })
            // With a keyword, a zero-overlap doc is not a lexical match; without a keyword, all match.
            .filter(|(ov, _)| q.text.is_none() || *ov > 0)
            .collect();
        // Order by (overlap DESC, id ASC); id tie-break makes it a total, deterministic order.
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        Ok(scored
            .into_iter()
            .take(limit.get() + 1) // +1 so the caller can detect truncation
            .enumerate()
            .map(|(i, (_, id))| LexicalHit {
                id,
                rank: (i + 1) as u32,
            })
            .collect())
    }

    async fn vector_search(
        &self,
        tenant: TenantId,
        emb: &Embedding,
        limit: Limit,
        _ef: EfSearch,
    ) -> Result<Vec<VectorHit>, SearchError> {
        let embs = self.embs.lock().expect("lock");
        let q = emb.as_slice();
        let mut scored: Vec<(f32, CanonicalPersonId)> = embs
            .iter()
            .filter(|((t, _), _)| *t == tenant.0)
            .map(|((_, p), v)| {
                let dot: f32 = q.iter().zip(&v.embedding).map(|(a, b)| a * b).sum();
                (dot, CanonicalPersonId(domain::PersonId(*p)))
            })
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        Ok(scored
            .into_iter()
            .take(limit.get() + 1)
            .enumerate()
            .map(|(i, (_, id))| VectorHit {
                id,
                rank: (i + 1) as u32,
            })
            .collect())
    }

    async fn facet_filter(
        &self,
        tenant: TenantId,
        f: &FacetFilter,
        limit: Limit,
    ) -> Result<Vec<CanonicalPersonId>, SearchError> {
        let docs = self.docs.lock().expect("lock");
        // Ordered by (confidence DESC, id ASC) so the top-`limit` candidates are the right ones for a
        // Facet-mode confidence ranking even when more than `limit` match (the port's ordering contract).
        let mut matched: Vec<(Confidence, CanonicalPersonId)> = docs
            .iter()
            .filter(|((t, _), _)| *t == tenant.0)
            .filter(|(_, d)| f.matches(&doc_facet_map(&d.facets)))
            .map(|((_, p), d)| {
                (
                    row_confidence(&d.facets),
                    CanonicalPersonId(domain::PersonId(*p)),
                )
            })
            .collect();
        matched.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        Ok(matched
            .into_iter()
            .take(limit.get() + 1)
            .map(|(_, id)| id)
            .collect())
    }

    async fn facet_counts(
        &self,
        tenant: TenantId,
        base: &LexicalQuery,
    ) -> Result<BTreeMap<FacetKind, BTreeMap<FacetValue, u64>>, SearchError> {
        let docs = self.docs.lock().expect("lock");
        let mut counts: BTreeMap<FacetKind, BTreeMap<FacetValue, u64>> = BTreeMap::new();
        for (_, d) in docs.iter().filter(|((t, _), _)| *t == tenant.0) {
            if !base.facets.is_empty() && !base.facets.matches(&doc_facet_map(&d.facets)) {
                continue;
            }
            // COUNT(DISTINCT person): a person counts ONCE per (kind, value).
            let mut seen: BTreeSet<(FacetKind, FacetValue)> = BTreeSet::new();
            for f in &d.facets {
                if seen.insert((f.kind, f.value.clone())) {
                    *counts
                        .entry(f.kind)
                        .or_default()
                        .entry(f.value.clone())
                        .or_insert(0) += 1;
                }
            }
        }
        Ok(counts)
    }

    async fn upsert_document(&self, doc: &SearchDocument) -> Result<(), SearchError> {
        self.docs.lock().expect("lock").insert(
            key(doc.tenant_id, doc.canonical_person_id),
            StoredDoc {
                display: doc.display.clone(),
                body_text: doc.body_text.clone(),
                facets: doc.facets.clone(),
                golden_fingerprint: doc.golden_fingerprint,
                is_stale: false,
            },
        );
        Ok(())
    }

    async fn upsert_embedding(&self, e: &StoredEmbedding) -> Result<(), SearchError> {
        self.embs.lock().expect("lock").insert(
            key(e.tenant_id, e.canonical_person_id),
            StoredVec {
                input_sha: e.input_sha256,
                embedding: e.embedding.as_slice().to_vec(),
            },
        );
        Ok(())
    }

    async fn index_state(
        &self,
        tenant: TenantId,
        id: CanonicalPersonId,
    ) -> Result<Option<IndexState>, SearchError> {
        let k = key(tenant, id);
        let docs = self.docs.lock().expect("lock");
        let Some(d) = docs.get(&k) else {
            return Ok(None);
        };
        let embedding_input_sha = self.embs.lock().expect("lock").get(&k).map(|v| v.input_sha);
        Ok(Some(IndexState {
            golden_fingerprint: d.golden_fingerprint,
            embedding_input_sha,
        }))
    }

    async fn mark_stale(&self, tenant: TenantId, id: CanonicalPersonId) -> Result<(), SearchError> {
        if let Some(d) = self.docs.lock().expect("lock").get_mut(&key(tenant, id)) {
            d.is_stale = true;
        }
        Ok(())
    }

    async fn hydrate_hits(
        &self,
        tenant: TenantId,
        ids: &[CanonicalPersonId],
    ) -> Result<BTreeMap<CanonicalPersonId, HitRow>, SearchError> {
        let docs = self.docs.lock().expect("lock");
        let mut out = BTreeMap::new();
        for &id in ids {
            if let Some(d) = docs.get(&key(tenant, id)) {
                let mut facets: BTreeMap<FacetKind, Vec<FacetHit>> = BTreeMap::new();
                for f in &d.facets {
                    facets.entry(f.kind).or_default().push(FacetHit {
                        value: f.value.clone(),
                        display: f.display.clone(),
                        redaction_flag: f.redaction_flag,
                    });
                }
                out.insert(
                    id,
                    HitRow {
                        display: d.display.clone(),
                        facets,
                        provenance: row_provenance(&d.facets),
                        confidence: row_confidence(&d.facets),
                        is_stale: d.is_stale,
                    },
                );
            }
        }
        Ok(out)
    }
}

/// A deterministic fake embedder: a seeded pseudo-vector (unit-normalized) of a fixed small dimension.
pub struct FakeEmbedder {
    model: EmbeddingModel,
    version: EmbedderVersion,
    dimension: u32,
}

impl Default for FakeEmbedder {
    fn default() -> Self {
        Self {
            model: EmbeddingModel("fake-embed".to_string()),
            version: EmbedderVersion("1".to_string()),
            dimension: 8,
        }
    }
}

impl FakeEmbedder {
    /// A fake embedder producing 8-dim unit vectors.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl Embedder for FakeEmbedder {
    fn model(&self) -> &EmbeddingModel {
        &self.model
    }
    fn dimension(&self) -> Dimension {
        Dimension(self.dimension)
    }
    fn extractor_version(&self) -> &EmbedderVersion {
        &self.version
    }
    async fn embed(&self, text: &str) -> Result<Embedding, EmbedError> {
        // Deterministic: hash the text into a seed, expand into `dimension` floats, unit-normalize.
        let mut seed: u64 = 1469598103934665603; // FNV offset basis
        for b in text.bytes() {
            seed = (seed ^ u64::from(b)).wrapping_mul(1099511628211);
        }
        let mut v: Vec<f32> = (0..self.dimension)
            .map(|i| {
                let x = seed.wrapping_add(u64::from(i).wrapping_mul(0x9E3779B97F4A7C15));
                // Map to [-1, 1).
                ((x >> 11) as f32 / (1u64 << 53) as f32) * 2.0 - 1.0
            })
            .collect();
        let norm = v
            .iter()
            .map(|x| x * x)
            .sum::<f32>()
            .sqrt()
            .max(f32::EPSILON);
        for x in &mut v {
            *x /= norm;
        }
        Embedding::new(v).map_err(|_| EmbedError::Unavailable)
    }
}

/// A fake embedder that always fails (to exercise the degrade path).
pub struct FailingEmbedder;

#[async_trait]
impl Embedder for FailingEmbedder {
    fn model(&self) -> &EmbeddingModel {
        static M: std::sync::OnceLock<EmbeddingModel> = std::sync::OnceLock::new();
        M.get_or_init(|| EmbeddingModel("fake-embed".to_string()))
    }
    fn dimension(&self) -> Dimension {
        Dimension(8)
    }
    fn extractor_version(&self) -> &EmbedderVersion {
        static V: std::sync::OnceLock<EmbedderVersion> = std::sync::OnceLock::new();
        V.get_or_init(|| EmbedderVersion("1".to_string()))
    }
    async fn embed(&self, _text: &str) -> Result<Embedding, EmbedError> {
        Err(EmbedError::Unavailable)
    }
}
