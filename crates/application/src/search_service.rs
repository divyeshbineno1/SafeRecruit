//! `SearchService` — the async orchestrator for hybrid search. All determinism-sensitive logic is
//! pure + in the domain (`rrf_fuse`, `normalize_facet`); this layer only sequences the signals,
//! applies the PolicyGate scope/redaction, audits via the AccessLog, and assembles the explicit
//! limit/returned/truncated/degraded response. Facets constrain the candidate set in EVERY mode; the
//! mode chooses only the ranker. The port returns up to `limit+1` items so truncation is detectable.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use domain::search::SearchQuery;
use domain::value::datum::{DatumValue, Field};
use domain::{
    AssertionId, CanonicalPersonId, Clock, DegradedReason, DisplayName, EfSearch, FacetKind,
    FacetValue, RankSignal, RankedItem, RankedList, RrfK, SearchHit, SearchMode, SearchResults,
    Sha256Digest, TenantId, Timestamp, normalize_facet,
};
use sha2::{Digest, Sha256};

use crate::actor::Actor;
use crate::policy::PolicyGate;
use crate::policy::profile::RedactionMode;
use crate::ports::AccessLog;
use crate::ports::access_log::{AccessAction, AccessEntry};
use crate::ports::person_graph::{GoldenDatum, Predicate};
use crate::ports::search::{
    DocFacet, Embedder, HitRow, LexicalQuery, SearchDocument, SearchError, SearchIndex,
    StoredEmbedding,
};

/// The projected golden view of one canonical person, assembled from `PersonGraphRepo::golden`.
#[derive(Clone, Debug)]
pub struct GoldenPersonView {
    /// The canonical person.
    pub canonical_person_id: CanonicalPersonId,
    /// Golden display name, if any.
    pub display: Option<DisplayName>,
    /// The survivorship-winner datums.
    pub golden: Vec<GoldenDatum>,
}

/// What a reindex did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReindexOutcome {
    /// Golden fingerprint unchanged — nothing rebuilt.
    Unchanged,
    /// Document rebuilt; embedding skipped (embed input unchanged or embedder unavailable).
    RebuiltLexicalOnly,
    /// Document rebuilt AND re-embedded.
    RebuiltWithReembed,
}

/// The hybrid search use-case.
pub struct SearchService {
    index: Arc<dyn SearchIndex>,
    embedder: Arc<dyn Embedder>,
    policy: Arc<dyn PolicyGate>,
    access_log: Arc<dyn AccessLog>,
    clock: Arc<dyn Clock>,
    rrf_k: RrfK,
    ef_search: EfSearch,
}

impl SearchService {
    /// Wire the service. `rrf_k`/`ef_search` are injected fixed params (composition root).
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        index: Arc<dyn SearchIndex>,
        embedder: Arc<dyn Embedder>,
        policy: Arc<dyn PolicyGate>,
        access_log: Arc<dyn AccessLog>,
        clock: Arc<dyn Clock>,
        rrf_k: RrfK,
        ef_search: EfSearch,
    ) -> Self {
        Self {
            index,
            embedder,
            policy,
            access_log,
            clock,
            rrf_k,
            ef_search,
        }
    }

    /// Run a tenant-scoped hybrid search.
    pub async fn search(
        &self,
        actor: &Actor,
        q: SearchQuery,
    ) -> Result<SearchResults, SearchError> {
        let tenant = q.tenant_id;
        let limit = q.limit.get();
        let lq = LexicalQuery {
            text: q.text.clone(),
            facets: q.facets.clone(),
        };
        let mut degraded: Option<DegradedReason> = None;

        // --- gather ranked candidates (up to limit+1) as (id, lexical_rank, vector_rank) ---
        let mut ranked: Vec<(CanonicalPersonId, Option<u32>, Option<u32>)> = match q.mode {
            SearchMode::Lexical => self
                .index
                .lexical_search(tenant, &lq, q.limit)
                .await?
                .into_iter()
                .map(|h| (h.id, Some(h.rank), None))
                .collect(),

            SearchMode::Facet => {
                if q.text.is_some() {
                    self.index
                        .lexical_search(tenant, &lq, q.limit)
                        .await?
                        .into_iter()
                        .map(|h| (h.id, Some(h.rank), None))
                        .collect()
                } else {
                    // Pure facet filter; order is (confidence DESC, id ASC), applied after hydration.
                    self.index
                        .facet_filter(tenant, &q.facets, q.limit)
                        .await?
                        .into_iter()
                        .map(|id| (id, None, None))
                        .collect()
                }
            }

            SearchMode::Hybrid => {
                let lex = self.index.lexical_search(tenant, &lq, q.limit).await?;
                let mut lists = vec![RankedList {
                    signal: RankSignal::Lexical,
                    items: lex
                        .iter()
                        .map(|h| RankedItem {
                            id: h.id,
                            rank: h.rank,
                        })
                        .collect(),
                }];
                if let Some(sem) = &q.semantic {
                    match self.embedder.embed(sem.as_str()).await {
                        Ok(emb) => match self
                            .index
                            .vector_search(tenant, &emb, q.limit, self.ef_search)
                            .await
                        {
                            Ok(vhits) => lists.push(RankedList {
                                signal: RankSignal::Vector,
                                items: self.facet_constrained_vector(tenant, &q, vhits).await?,
                            }),
                            Err(_) => degraded = Some(DegradedReason::VectorUnavailable),
                        },
                        Err(_) => degraded = Some(DegradedReason::EmbedderUnavailable),
                    }
                }
                domain::rrf_fuse(&lists, self.rrf_k)
                    .into_iter()
                    .map(|f| {
                        (
                            f.id,
                            f.contributions.get(&RankSignal::Lexical).copied(),
                            f.contributions.get(&RankSignal::Vector).copied(),
                        )
                    })
                    .collect()
            }
        };

        // --- hydrate (before truncation, so the Facet-mode confidence sort is over the full set) ---
        let ids: Vec<CanonicalPersonId> = ranked.iter().map(|(id, _, _)| *id).collect();
        let rows = self.index.hydrate_hits(tenant, &ids).await?;

        if matches!(q.mode, SearchMode::Facet) && q.text.is_none() {
            ranked.sort_by(|a, b| {
                let ca = rows.get(&a.0).map(|r| r.confidence);
                let cb = rows.get(&b.0).map(|r| r.confidence);
                cb.cmp(&ca).then_with(|| a.0.cmp(&b.0)) // confidence DESC, id ASC
            });
        }

        let truncated = ranked.len() > limit;
        ranked.truncate(limit);

        // --- build hits + apply redaction (Enforce masks flagged facets + logs a withhold entry) ---
        let enforce = self.policy.redaction_mode() == RedactionMode::Enforce;
        let profile = self.policy.profile();
        let at = Timestamp::new(self.clock.now());
        let mut hits: Vec<SearchHit> = Vec::with_capacity(ranked.len());
        let mut withholds: Vec<AccessEntry> = Vec::new();

        for (pos, (id, lexical_rank, vector_rank)) in ranked.iter().enumerate() {
            let Some(row) = rows.get(id) else { continue };
            if row.is_stale {
                degraded.get_or_insert(DegradedReason::IndexStale);
            }
            let (matched_facets, matched_facet_displays) =
                Self::visible_facets(row, enforce, actor, profile, at, &mut withholds);
            hits.push(SearchHit {
                canonical_person_id: *id,
                display: row.display.clone(),
                matched_facets,
                matched_facet_displays,
                lexical_rank: *lexical_rank,
                vector_rank: *vector_rank,
                fused_rank: (pos + 1) as u32,
                provenance: row.provenance.clone(),
                confidence: row.confidence,
            });
        }

        let mut facet_counts = self.index.facet_counts(tenant, &lq).await?;
        if enforce {
            // The drill-down must not leak a redaction-flagged facet value either (not just the
            // per-hit display) — drop flagged values from the aggregate under Enforce.
            for values in facet_counts.values_mut() {
                values.retain(|v, _| !is_redaction_flagged(v.as_str()));
            }
            // Drop a kind whose values are ALL now redacted: a present-but-empty `{Skill: {}}` would
            // itself confirm "a skill facet existed here and was withheld" (existence leak) and differ
            // in shape from a kind that genuinely has no facets (absent). Absent == no such facet.
            facet_counts.retain(|_, values| !values.is_empty());
        }

        // --- audit: one 'search' entry (predicate = query fingerprint, NEVER the raw text) + any
        // per-facet 'withhold' entries. Recording seam is on in BOTH profiles. ---
        for w in withholds {
            self.record(tenant, w).await?;
        }
        self.record(
            tenant,
            AccessEntry {
                actor: actor.id().to_string(),
                action: AccessAction::Search,
                subject: None,
                predicate: Some(Predicate(query_fingerprint(&q))),
                policy_profile: profile,
                at,
            },
        )
        .await?;

        let returned = hits.len();
        Ok(SearchResults {
            hits,
            facet_counts,
            degraded,
            limit: q.limit,
            returned,
            truncated,
        })
    }

    /// Intersect the approximate vector hits with the facet candidate set (facets are intersective in
    /// every mode; `vector_search` itself is not facet-aware), re-ranking 1-based within the survivors.
    async fn facet_constrained_vector(
        &self,
        tenant: TenantId,
        q: &SearchQuery,
        vhits: Vec<crate::ports::search::VectorHit>,
    ) -> Result<Vec<RankedItem>, SearchError> {
        if q.facets.is_empty() {
            return Ok(vhits
                .into_iter()
                .map(|h| RankedItem {
                    id: h.id,
                    rank: h.rank,
                })
                .collect());
        }
        let cand: BTreeSet<CanonicalPersonId> = self
            .index
            .facet_filter(tenant, &q.facets, q.limit)
            .await?
            .into_iter()
            .collect();
        Ok(vhits
            .into_iter()
            .filter(|h| cand.contains(&h.id))
            .enumerate()
            .map(|(i, h)| RankedItem {
                id: h.id,
                rank: (i + 1) as u32,
            })
            .collect())
    }

    /// The facets visible for a hit: all of the person's facets, minus any redaction-flagged ones when
    /// Enforce is active (each mask emits a withhold entry — never a silent drop).
    fn visible_facets(
        row: &HitRow,
        enforce: bool,
        actor: &Actor,
        profile: domain::PolicyProfile,
        at: Timestamp,
        withholds: &mut Vec<AccessEntry>,
    ) -> (
        BTreeMap<FacetKind, Vec<FacetValue>>,
        BTreeMap<FacetKind, Vec<String>>,
    ) {
        let mut values: BTreeMap<FacetKind, Vec<FacetValue>> = BTreeMap::new();
        let mut displays: BTreeMap<FacetKind, Vec<String>> = BTreeMap::new();
        for (kind, facets) in &row.facets {
            for fh in facets {
                if enforce && fh.redaction_flag {
                    withholds.push(AccessEntry {
                        actor: actor.id().to_string(),
                        action: AccessAction::Withhold,
                        subject: None,
                        predicate: Some(Predicate(kind.as_str().to_string())),
                        policy_profile: profile,
                        at,
                    });
                    continue;
                }
                values.entry(*kind).or_default().push(fh.value.clone());
                displays.entry(*kind).or_default().push(fh.display.clone());
            }
        }
        (values, displays)
    }

    async fn record(&self, tenant: TenantId, entry: AccessEntry) -> Result<(), SearchError> {
        self.access_log
            .record(tenant, entry)
            .await
            .map_err(|e| SearchError::Backend(e.to_string()))
    }

    /// The rebuild-on-golden-change seam: rebuild the document + facets from `golden`, compute the
    /// fingerprint, and re-embed ONLY when the embed-input text changed (idempotent, cost-aware).
    pub async fn reindex_person(
        &self,
        tenant: TenantId,
        golden: &GoldenPersonView,
    ) -> Result<ReindexOutcome, SearchError> {
        let id = golden.canonical_person_id;
        let (body_text, facets) = project_golden(golden);
        let golden_fingerprint = fingerprint_facets(&body_text, &facets);
        let embed_input = body_text.clone();
        let input_sha = sha256_digest(embed_input.as_bytes());

        let state = self.index.index_state(tenant, id).await?;
        if state.is_some_and(|s| s.golden_fingerprint == golden_fingerprint) {
            return Ok(ReindexOutcome::Unchanged);
        }

        let doc = SearchDocument {
            tenant_id: tenant,
            canonical_person_id: id,
            display: golden.display.clone(),
            body_text,
            facets,
            golden_fingerprint,
            lang: "simple".to_string(),
            built_at: Timestamp::new(self.clock.now()),
        };
        self.index.upsert_document(&doc).await?;

        let reembed = state
            .and_then(|s| s.embedding_input_sha)
            .is_none_or(|prev| prev != input_sha);
        if !reembed {
            return Ok(ReindexOutcome::RebuiltLexicalOnly);
        }
        match self.embedder.embed(&embed_input).await {
            Ok(embedding) => {
                self.index
                    .upsert_embedding(&StoredEmbedding {
                        tenant_id: tenant,
                        canonical_person_id: id,
                        model: self.embedder.model().clone(),
                        dimension: self.embedder.dimension(),
                        extractor_version: self.embedder.extractor_version().clone(),
                        input_sha256: input_sha,
                        embedding,
                        embedded_at: Timestamp::new(self.clock.now()),
                    })
                    .await?;
                Ok(ReindexOutcome::RebuiltWithReembed)
            }
            // Embedder unavailable: the lexical doc is rebuilt; the embedding is deferred (never a
            // silent failure — the doc is fresh, the vector will re-embed on the next reindex).
            Err(_) => Ok(ReindexOutcome::RebuiltLexicalOnly),
        }
    }
}

/// Project a golden view into `(body_text, facets)`. Deterministic: datums are visited in
/// `(field, value)` order so `body_text` + the facet list + the fingerprint are byte-stable.
fn project_golden(golden: &GoldenPersonView) -> (String, Vec<DocFacet>) {
    let mut sorted: Vec<&GoldenDatum> = golden.golden.iter().collect();
    sorted.sort_by(|a, b| {
        field_key(&a.datum.field)
            .cmp(field_key(&b.datum.field))
            .then_with(|| value_text(&a.datum.value).cmp(&value_text(&b.datum.value)))
    });

    let mut body_parts: Vec<String> = Vec::new();
    let mut facets: Vec<DocFacet> = Vec::new();
    for gd in sorted {
        let Some(text) = value_text(&gd.datum.value) else {
            continue;
        };
        body_parts.push(text.to_string());
        if let Some(kind) = facet_kind(&gd.datum.field) {
            facets.push(DocFacet {
                kind,
                value: normalize_facet(text),
                display: text.to_string(),
                confidence: gd.datum.confidence,
                assertion_id: AssertionId(gd.datum.id.0),
                provenance: gd.datum.provenance.clone(),
                redaction_flag: is_redaction_flagged(text),
            });
        }
    }
    (body_parts.join(" "), facets)
}

fn value_text(v: &DatumValue) -> Option<&str> {
    match v {
        DatumValue::Text(t) => Some(t),
        DatumValue::Normalized { raw, .. } => Some(raw),
        DatumValue::Unavailable(_) => None,
    }
}

fn field_key(f: &Field) -> &str {
    match f {
        Field::Name => "name",
        Field::Handle => "handle",
        Field::Employer => "employer",
        Field::University => "university",
        Field::Skill => "skill",
        Field::Title => "title",
        Field::Location => "location",
        Field::Bio => "bio",
        Field::Reference => "reference",
        Field::Other(s) => s.as_ref(),
    }
}

fn facet_kind(f: &Field) -> Option<FacetKind> {
    match f {
        Field::Employer => Some(FacetKind::Employer),
        Field::University => Some(FacetKind::University),
        Field::Skill => Some(FacetKind::Skill),
        _ => None,
    }
}

/// A deliberately-minimal placeholder for the DPDP/jurisdiction engine: flag a facet value as
/// redaction-sensitive if it contains a protected-class term (case-insensitive). Real classification
/// is deferred (`AGENTS §6`); this exists so the compliant search rail is testable.
fn is_redaction_flagged(value: &str) -> bool {
    const PROTECTED: &[&str] = &[
        "religion",
        "religious",
        "ethnicity",
        "disability",
        "pregnant",
    ];
    let lower = value.to_lowercase();
    PROTECTED.iter().any(|t| lower.contains(t))
}

fn sha256_digest(bytes: &[u8]) -> Sha256Digest {
    let mut h = Sha256::new();
    h.update(bytes);
    Sha256Digest::from_bytes(h.finalize().into())
}

/// A stable fingerprint over the ordered document body + facet tuples (used to detect golden change).
fn fingerprint_facets(body: &str, facets: &[DocFacet]) -> Sha256Digest {
    let mut h = Sha256::new();
    h.update(body.as_bytes());
    for f in facets {
        h.update([0x1f]);
        h.update(f.kind.as_str().as_bytes());
        h.update([0x1f]);
        h.update(f.value.as_str().as_bytes());
        h.update([0x1f]);
        h.update(f.confidence.value().to_bits().to_be_bytes());
        h.update([0x1f]);
        h.update(f.assertion_id.0.as_bytes());
    }
    Sha256Digest::from_bytes(h.finalize().into())
}

/// The audit predicate for a query — a sha256 over the query (NEVER the raw text).
fn query_fingerprint(q: &SearchQuery) -> String {
    let bytes = serde_json::to_vec(q).unwrap_or_default();
    sha256_digest(&bytes).to_hex()
}
