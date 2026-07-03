//! Node materialization — the live acquisition→extraction→graph-write step of a scan (AGENTS §10
//! S2/S3), behind a Strategy so the orchestration is identical whether the graph is pre-materialized
//! (tests, re-scans: [`GraphMaterializer`]) or built live from the sources
//! ([`AcquisitionMaterializer`]: discovery → polite fetch → `EnrichmentPipeline` → repo writes).
//!
//! The materializer NEVER publishes events — it returns/records data and the single deterministic
//! orchestration loop in `ScanService` does all publishing, so async scheduling cannot reorder the
//! stream. Absence is never silent: an unavailable discovery/fetch is written to the graph as an
//! explicit `unavailable` datum (or surfaced as the `SourceUnavailable` terminal when the scan
//! cannot proceed at all).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use domain::{
    Confidence, Datum, DatumId, DatumValue, EntityKind, ExtractedEntity, FetchContext,
    FetchOutcome, FetchTarget, Field, IdentityCandidate, LocalId, Person, PersonId, PersonName,
    Platform, Polarity, Provenance, RawCapture, ScanId, SearchOutcome, SearchQuery, Sha256Digest,
    SourceId, SubjectKey, SubjectRef, TenantId, Unavailable, ValidInterval, subject_key,
};

use crate::enrichment::{EnrichmentInput, EnrichmentOutcome, EnrichmentPipeline, PipelineConfig};
use crate::policy::PolicyGate;
use crate::ports::person_graph::{GoldenDatum, PersonGraphRepo};
use crate::ports::{Chunker, ExtractionRepo, LLMEnricher, SourceConnector};
use crate::scan_service::ScanError;

/// The wire predicate under which a discovered profile URL is recorded as evidence (and later read
/// back as the node's fetch target).
pub const PROFILE_URL_FIELD: &str = "profile_url";
/// The wire predicate under which an unavailable capture/discovery is recorded (absence ≠ clean).
pub const CAPTURE_FIELD: &str = "capture";
/// The wire predicate under which a discovery (search-engine) snippet is recorded as bio evidence.
pub const SUMMARY_FIELD: &str = "summary";

/// The per-scan context a materializer works under.
#[derive(Clone, Debug)]
pub struct MaterializeCtx {
    /// The owning tenant.
    pub tenant: TenantId,
    /// The scan session.
    pub scan_id: ScanId,
    /// The queried candidate name (drives root discovery).
    pub name: String,
    /// The requested sources, in preference order.
    pub sources: Vec<SourceId>,
}

/// How the scan root was resolved.
#[derive(Clone, Debug)]
pub enum RootResolution {
    /// The root person exists in the graph (pre-existing or freshly discovered + persisted).
    Resolved,
    /// Discovery could not proceed on ANY requested source — the scan must stop with the explicit
    /// `SourceUnavailable` terminal (never a silent empty).
    Unavailable {
        /// The (first) unavailable source.
        source: SourceId,
        /// The HTTP status, if the failure was an HTTP one.
        http_status: Option<u16>,
        /// A short, non-PII note (the snake_case unavailable reason).
        note: String,
    },
}

/// The scan-time node materialization strategy.
#[async_trait]
pub trait NodeMaterializer: Send + Sync {
    /// Whether `ScanService::start` must reject a command without an explicit root (no acquisition
    /// path is wired, so a name cannot be resolved to a candidate).
    fn requires_explicit_root(&self) -> bool;

    /// The sources this materializer can serve, or `None` for "no restriction" (used by `start`
    /// validation so an unknown source is a 400, not a mid-scan surprise).
    fn supported_sources(&self) -> Option<Vec<SourceId>>;

    /// Resolve the scan root for a name-only command: discover candidates, pick one
    /// deterministically, and persist it AS `root_id`. Never called when the caller supplied an
    /// explicit root.
    async fn resolve_root(
        &self,
        ctx: &MaterializeCtx,
        root_id: PersonId,
    ) -> Result<RootResolution, ScanError>;

    /// Materialize one frontier node BEFORE expansion: fetch its sources, extract, and write
    /// datums/edges/persons to the graph so `expansion_neighbors` sees the live associates.
    /// Absence (blocked/empty/no-evidence) is written as explicit `unavailable` datums.
    async fn materialize(&self, ctx: &MaterializeCtx, node: PersonId) -> Result<(), ScanError>;

    /// Release any per-scan working state once the scan reaches its terminal (both success and
    /// error paths). Default no-op; the live materializer evicts the scan's entity-resolution map
    /// entries so a long-lived process does not leak one entry per discovered entity forever.
    async fn scan_finished(&self, _tenant: TenantId, _scan_id: ScanId) {}
}

/// The graph-as-source-of-truth strategy: the graph is already materialized (seeded fixtures,
/// re-scans over persisted data), so materialization is a no-op and an explicit root is required.
pub struct GraphMaterializer;

#[async_trait]
impl NodeMaterializer for GraphMaterializer {
    fn requires_explicit_root(&self) -> bool {
        true
    }

    fn supported_sources(&self) -> Option<Vec<SourceId>> {
        None
    }

    async fn resolve_root(
        &self,
        _ctx: &MaterializeCtx,
        _root_id: PersonId,
    ) -> Result<RootResolution, ScanError> {
        Err(ScanError::Invalid(
            "an explicit root is required (no acquisition path is wired)".to_string(),
        ))
    }

    async fn materialize(&self, _ctx: &MaterializeCtx, _node: PersonId) -> Result<(), ScanError> {
        Ok(())
    }
}

/// Tunables for the live acquisition path.
#[derive(Clone, Copy, Debug)]
pub struct MaterializeConfig {
    /// Max discovery candidates considered per name lookup.
    pub max_candidates: usize,
    /// Max profile URLs fetched per node materialization.
    pub max_captures_per_node: usize,
}

impl Default for MaterializeConfig {
    fn default() -> Self {
        Self {
            max_candidates: 3,
            // One capture per node: survivorship keeps a single current `profile_url` datum per
            // subject, so a node has one canonical fetch target. Multiple platform profiles per
            // person are a future MULTI-SOURCE extension (distinct predicates/edges), not a
            // silent truncation of one subject's URLs.
            max_captures_per_node: 1,
        }
    }
}

/// The extraction pipeline's building blocks. The materializer assembles a FRESH
/// [`EnrichmentPipeline`] per capture, runs it, then writes the projection to the person-graph
/// ITSELF (per scan, never content-deduped). The `extraction` port therefore MUST be a run-ledger
/// recorder (`PostgresExtractionRepo::run_only` / the in-memory fake): it records the
/// `extraction_run` provenance row but must NOT also write assertions, or a content-identical
/// re-scan would double-write (collide) or swallow the scan-contextual graph write.
#[derive(Clone)]
pub struct PipelineParts {
    /// The LLM extraction port.
    pub enricher: Arc<dyn LLMEnricher>,
    /// The chunk planner.
    pub chunker: Arc<dyn Chunker>,
    /// The extraction-run provenance ledger (run row ONLY — the SCAN owns the graph write).
    pub extraction: Arc<dyn ExtractionRepo>,
    /// Pipeline tunables.
    pub config: PipelineConfig,
}

/// The scan-scoped exact-key entity→person resolution map (shared between the materializer and its
/// per-capture stages; a std Mutex, never held across an await).
type ResolvedMap = Arc<Mutex<BTreeMap<(TenantId, ScanId, SubjectKey), PersonId>>>;

/// The live strategy: name→candidates (SourceConnector discovery), polite fetch, P4
/// `EnrichmentPipeline` extraction, then a direct per-scan person-graph write that resolves
/// extracted entities to graph persons. Entity→person resolution is scan-scoped by exact
/// [`SubjectKey`] (the same key the pipeline dedupes on cross-chunk); cross-scan / cross-platform
/// resolution is the future identity module — never guessed here.
pub struct AcquisitionMaterializer {
    connectors: Vec<Arc<dyn SourceConnector>>,
    graph: Arc<dyn PersonGraphRepo>,
    parts: PipelineParts,
    gate: Arc<dyn PolicyGate>,
    clock: Arc<dyn domain::Clock>,
    ids: Arc<dyn domain::IdGenerator>,
    cfg: MaterializeConfig,
    resolved: ResolvedMap,
}

impl AcquisitionMaterializer {
    /// Wire the live path from its ports.
    #[must_use]
    pub fn new(
        connectors: Vec<Arc<dyn SourceConnector>>,
        graph: Arc<dyn PersonGraphRepo>,
        parts: PipelineParts,
        gate: Arc<dyn PolicyGate>,
        clock: Arc<dyn domain::Clock>,
        ids: Arc<dyn domain::IdGenerator>,
        cfg: MaterializeConfig,
    ) -> Self {
        Self {
            connectors,
            graph,
            parts,
            gate,
            clock,
            ids,
            cfg,
            resolved: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    fn fetch_ctx(&self, ctx: &MaterializeCtx) -> FetchContext {
        FetchContext {
            tenant_id: ctx.tenant,
            scan_id: ctx.scan_id,
            clock: self.clock.clone(),
            ids: self.ids.clone(),
            politeness: self.gate.resolve_politeness(""),
        }
    }

    fn connector_for(&self, source: &SourceId) -> Option<&Arc<dyn SourceConnector>> {
        self.connectors
            .iter()
            .find(|c| c.source().source_id() == *source)
    }

    fn now(&self) -> domain::Timestamp {
        domain::Timestamp::new(self.clock.now())
    }

    /// The number of live entity-resolution entries (a leak/eviction probe for tests).
    #[must_use]
    pub fn resolution_entries(&self) -> usize {
        self.resolved.lock().expect("resolution map lock").len()
    }

    /// Bind `key` → `person` for this scan (idempotent; the first binding wins).
    fn remember(&self, ctx: &MaterializeCtx, key: SubjectKey, person: PersonId) -> PersonId {
        let mut map = self.resolved.lock().expect("resolution map lock");
        *map.entry((ctx.tenant, ctx.scan_id, key)).or_insert(person)
    }

    /// Look up a scan-scoped key.
    fn recall(&self, ctx: &MaterializeCtx, key: &SubjectKey) -> Option<PersonId> {
        let map = self.resolved.lock().expect("resolution map lock");
        map.get(&(ctx.tenant, ctx.scan_id, key.clone())).copied()
    }

    /// The stable scan-scoped key for a bare display name (no platform/handle evidence).
    fn display_key(display: &str) -> SubjectKey {
        subject_key(&ExtractedEntity {
            local_id: LocalId(0),
            kind: EntityKind::Person,
            display: display.to_string(),
            platform: None,
            handle: None,
        })
    }

    /// The stable scan-scoped key for a platform handle (matches the h-key the enricher's
    /// `subject_key` produces for the profile owner of a social/profile page).
    fn handle_key(platform: &Platform, handle: &str) -> SubjectKey {
        subject_key(&ExtractedEntity {
            local_id: LocalId(0),
            kind: EntityKind::Person,
            display: String::new(),
            platform: Some(platform.clone()),
            handle: Some(handle.to_string()),
        })
    }

    /// Bind a discovered candidate's identity keys → `person` so the SAME person, re-surfaced by the
    /// page extraction (by display OR by platform+handle), resolves back to `person` instead of
    /// forking onto a duplicate node. Seeds both the display key and (when known) the handle key.
    fn seed_candidate_keys(
        &self,
        ctx: &MaterializeCtx,
        person: PersonId,
        candidate: &IdentityCandidate,
    ) {
        self.remember(ctx, Self::display_key(&candidate.display), person);
        if let Some(handle) = &candidate.handle {
            self.remember(
                ctx,
                Self::handle_key(&candidate.platform, handle.as_str()),
                person,
            );
        }
    }

    /// Deterministic candidate pick: highest confidence, ties broken by the lexicographically
    /// smallest url. `min_by` (best sorts first) returns the FIRST minimal element, so a full
    /// `(confidence, url)` tie resolves to two indistinguishable candidates — order-independent.
    fn pick<'a>(&self, candidates: &'a [IdentityCandidate]) -> Option<&'a IdentityCandidate> {
        candidates
            .iter()
            .take(self.cfg.max_candidates)
            .min_by(|a, b| {
                b.confidence
                    .value()
                    .total_cmp(&a.confidence.value())
                    .then_with(|| a.url.cmp(&b.url))
            })
    }

    /// Record a discovered candidate's identity evidence on `person`: the profile URL (the later
    /// fetch target) and, when present, the platform handle.
    async fn write_candidate_evidence(
        &self,
        ctx: &MaterializeCtx,
        person: PersonId,
        candidate: &IdentityCandidate,
    ) -> Result<(), ScanError> {
        self.write_datum(
            ctx,
            person,
            Field::Other(PROFILE_URL_FIELD.into()),
            DatumValue::Text(candidate.url.clone()),
            candidate.confidence,
            candidate.provenance.clone(),
        )
        .await?;
        if let Some(handle) = &candidate.handle {
            self.write_datum(
                ctx,
                person,
                Field::Handle,
                DatumValue::Text(handle.as_str().to_string()),
                candidate.confidence,
                candidate.provenance.clone(),
            )
            .await?;
        }
        // The search-engine snippet is JS-free pre-rendered evidence (bio, affiliations, often the
        // only view of walled socials) — record it under its OWN `summary` predicate so it survives
        // alongside (not colliding with) the page-extracted `bio`, preserving signals the page meta
        // may lack (e.g. education).
        if let Some(summary) = &candidate.summary {
            let s = summary.trim();
            if s.len() > 12 {
                self.write_datum(
                    ctx,
                    person,
                    Field::Other(SUMMARY_FIELD.into()),
                    DatumValue::Text(s.to_string()),
                    candidate.confidence,
                    candidate.provenance.clone(),
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn write_datum(
        &self,
        ctx: &MaterializeCtx,
        subject: PersonId,
        field: Field,
        value: DatumValue,
        confidence: Confidence,
        provenance: Provenance,
    ) -> Result<(), ScanError> {
        let datum = Datum {
            id: DatumId(self.ids.next_id()),
            tenant: ctx.tenant,
            subject: SubjectRef::Person(subject),
            field,
            value,
            polarity: Polarity::Asserted,
            confidence,
            provenance,
            source_span: None,
            valid_time: ValidInterval {
                from: self.now(),
                to: None,
            },
        };
        self.graph.upsert_datum(ctx.tenant, &datum).await?;
        Ok(())
    }

    /// Absence ≠ clean: record an explicit `unavailable` capture datum on the node.
    async fn write_unavailable(
        &self,
        ctx: &MaterializeCtx,
        node: PersonId,
        unavailable: &Unavailable,
    ) -> Result<(), ScanError> {
        self.write_datum(
            ctx,
            node,
            Field::Other(CAPTURE_FIELD.into()),
            DatumValue::Unavailable(unavailable.reason.to_datum_reason()),
            Confidence::certain(),
            unavailable.provenance.clone(),
        )
        .await
    }

    /// Absence ≠ clean: nothing matched this node anywhere — record the explicit not-found datum.
    async fn write_not_found(&self, ctx: &MaterializeCtx, node: PersonId) -> Result<(), ScanError> {
        let fctx = self.fetch_ctx(ctx);
        self.write_datum(
            ctx,
            node,
            Field::Other(CAPTURE_FIELD.into()),
            DatumValue::Unavailable(domain::UnavailableReason::NotFound),
            Confidence::certain(),
            placeholder_provenance(&fctx),
        )
        .await
    }

    /// Discover candidates for `name` over the requested sources, in order. Returns the winning
    /// candidate + the connector that found it, the unavailability that stopped EVERY source, or
    /// `NotFound` (no candidates anywhere, all sources reachable).
    async fn discover(&self, ctx: &MaterializeCtx, name: &str) -> Result<Discovery, ScanError> {
        let person_name = PersonName::new(name)
            .map_err(|e| ScanError::Invalid(format!("invalid candidate name: {e}")))?;
        let query = SearchQuery {
            name: person_name,
            hints: domain::Hints::default(),
            dork: domain::DorkSpec::default(),
            page: 1,
        };
        let fctx = self.fetch_ctx(ctx);
        let mut first_unavailable: Option<(SourceId, Unavailable)> = None;
        let mut any_reachable = false;
        for source in &ctx.sources {
            let Some(connector) = self.connector_for(source) else {
                continue; // start() validated sources; a race here is not a silent skip — see below
            };
            match connector
                .search(&query, &fctx)
                .await
                .map_err(|e| ScanError::Acquisition(e.to_string()))?
            {
                SearchOutcome::Candidates(candidates, _raw) => {
                    any_reachable = true;
                    if let Some(best) = self.pick(&candidates) {
                        return Ok(Discovery::Found {
                            candidate: best.clone(),
                            source: source.clone(),
                        });
                    }
                }
                SearchOutcome::Unavailable(u) => {
                    if first_unavailable.is_none() {
                        first_unavailable = Some((source.clone(), u));
                    }
                }
            }
        }
        if any_reachable {
            return Ok(Discovery::NotFound);
        }
        match first_unavailable {
            Some((source, u)) => Ok(Discovery::Unavailable { source, u }),
            // No requested source has a connector (start() validates this; defensive here) —
            // surfaced explicitly, never silently empty.
            None => Ok(Discovery::Unavailable {
                source: ctx
                    .sources
                    .first()
                    .cloned()
                    .unwrap_or_else(|| domain::SourceKind::PublicWeb.source_id()),
                u: Unavailable {
                    reason: domain::FetchUnavailableReason::Transport {
                        detail: "no connector registered for the requested sources".to_string(),
                    },
                    provenance: placeholder_provenance(&fctx),
                    retryable: false,
                },
            }),
        }
    }

    /// Fetch one target, run the extraction pipeline, and write the projection to the person-graph.
    async fn capture_and_extract(
        &self,
        ctx: &MaterializeCtx,
        node: PersonId,
        url: &str,
        source: &SourceId,
        discovery: Option<&str>,
    ) -> Result<(), ScanError> {
        // Never silently substitute a different connector: the recorded source came from a
        // start()-validated request, so a missing connector is a surfaced `unavailable`, not a
        // silent no-op or a fetch through the wrong platform.
        let Some(connector) = self.connector_for(source) else {
            let fctx = self.fetch_ctx(ctx);
            let u = Unavailable {
                reason: domain::FetchUnavailableReason::Transport {
                    detail: format!("no connector registered for source {source:?}"),
                },
                provenance: placeholder_provenance(&fctx),
                retryable: false,
            };
            return self.write_unavailable(ctx, node, &u).await;
        };
        let fctx = self.fetch_ctx(ctx);
        let target = FetchTarget {
            url: url.to_string(),
            identity: None,
        };
        match connector
            .fetch(&target, &fctx)
            .await
            .map_err(|e| ScanError::Acquisition(e.to_string()))?
        {
            FetchOutcome::Captured(cap) => self.extract(ctx, node, &cap, discovery).await,
            FetchOutcome::Unavailable(u) => self.write_unavailable(ctx, node, &u).await,
        }
    }

    /// Run the P4 pipeline over a capture, then write the projection DIRECTLY to the person-graph.
    /// The pipeline persist is a content-idempotent RUN LEDGER (`ExtractionRepo::run_only`); the
    /// SCAN owns the per-(scan,node) graph write here — so a re-scan of the same page (a NEW root
    /// id) always materializes, never silently deduped to an empty graph.
    async fn extract(
        &self,
        ctx: &MaterializeCtx,
        node: PersonId,
        cap: &RawCapture,
        discovery: Option<&str>,
    ) -> Result<(), ScanError> {
        // Extract over EVERY captured signal, not the body text alone. A JS-rendered SPA returns a
        // near-empty body, but its structured metadata (OpenGraph / `<meta description>` / JSON-LD,
        // already parsed by the connector into `cap.datums`) and the search-engine snippet carry the
        // real bio — search engines render the SPA for us. (Empirically + research-validated: the
        // rich data was in the meta + SERP snippet, never behind JS, so a headless browser is not
        // the fix here. See `evidence_text`.)
        let combined = evidence_text(cap, discovery);
        let full_text_sha256 = sha256_of(&combined);
        let input = EnrichmentInput {
            tenant_id: ctx.tenant,
            raw_sha256: cap.raw.sha256,
            full_text: Arc::from(combined.as_str()),
            full_text_sha256,
            lang: cap.full_text.lang.clone(),
            source_id: cap.provenance.source_id.clone(),
            base_provenance: cap.provenance.clone(),
        };
        let pipeline = EnrichmentPipeline::new(
            self.parts.enricher.clone(),
            self.parts.chunker.clone(),
            self.gate.clone(),
            self.parts.extraction.clone(),
            self.ids.clone(),
            Vec::new(),
            self.parts.config,
        );
        let outcome = pipeline
            .run(input)
            .await
            .map_err(|e| ScanError::Acquisition(e.to_string()))?;
        self.write_graph(ctx, node, &cap.provenance, outcome).await
    }

    /// Resolve the extraction's PERSON entities to graph persons (scan-scoped exact-key) and write
    /// the (already-redacted) datums + edges directly to the person-graph.
    ///
    /// - `EntityKind::Person` only becomes a graph node: organizations/locations are ATTRIBUTES
    ///   (recorded as `Field::Employer`/`Field::University`/… datums on the referring person), never
    ///   pseudo-persons the frontier would expand as fake associates.
    /// - The first person entity of the node's OWN capture IS the node (the page was reached via the
    ///   node's profile url), so it resolves to `node` regardless of whether its subject key is
    ///   display- or handle-shaped — the scanned person never forks onto a duplicate.
    /// - A datum whose subject is a non-person entity is dropped (its facts belong to a person as a
    ///   datum); a datum whose subject is NOT an entity at all (the pipeline's synthetic
    ///   unavailable-evidence subject) attaches to `node` — the capture is its evidence.
    async fn write_graph(
        &self,
        ctx: &MaterializeCtx,
        node: PersonId,
        capture_provenance: &Provenance,
        outcome: EnrichmentOutcome,
    ) -> Result<(), ScanError> {
        // The page was fetched from the node's own profile url: its first person entity is the node.
        if let Some(owner) = outcome
            .entities
            .iter()
            .find(|e| e.entity.kind == EntityKind::Person)
        {
            self.remember(ctx, owner.subject_key.clone(), node);
        }

        let entity_pids: BTreeSet<PersonId> =
            outcome.entities.iter().map(|e| e.person_id).collect();
        let mut pid_map: BTreeMap<PersonId, PersonId> = BTreeMap::new();
        for entity in &outcome.entities {
            if entity.entity.kind != EntityKind::Person {
                continue; // organizations/locations are datums, not person nodes.
            }
            let graph_pid = self
                .resolve_or_upsert(
                    ctx,
                    &entity.subject_key,
                    entity.person_id,
                    &entity.entity.display,
                    capture_provenance,
                )
                .await?;
            pid_map.insert(entity.person_id, graph_pid);
        }

        for mut datum in outcome.datums {
            let SubjectRef::Person(pid) = datum.subject else {
                self.graph.upsert_datum(ctx.tenant, &datum).await?;
                continue;
            };
            let resolved = match pid_map.get(&pid) {
                Some(&g) => Some(g),
                // A non-person entity's datum: its fact belongs to a person, not to a pseudo-node.
                None if entity_pids.contains(&pid) => None,
                // Not an entity at all: the synthetic unavailable-evidence subject -> the node.
                None => Some(node),
            };
            if let Some(subject) = resolved {
                datum.subject = SubjectRef::Person(subject);
                self.graph.upsert_datum(ctx.tenant, &datum).await?;
            }
        }

        for mut edge in outcome.edges {
            // Only person↔person edges enter the person-graph; an endpoint that is a non-person
            // entity (or unresolved) drops the edge — its info survives as a datum on the person.
            let (Some(&src), Some(&dst)) = (pid_map.get(&edge.src), pid_map.get(&edge.dst)) else {
                continue;
            };
            edge.src = src;
            edge.dst = dst;
            self.graph.add_edge(ctx.tenant, &edge).await?;
        }
        Ok(())
    }

    /// Resolve an entity's scan-scoped key to a graph person; first sighting upserts the person and
    /// binds the key. A key already bound (a prior sighting this scan, or `node` seeded as the page
    /// owner) resolves without a duplicate upsert.
    async fn resolve_or_upsert(
        &self,
        ctx: &MaterializeCtx,
        key: &SubjectKey,
        minted_pid: PersonId,
        display: &str,
        provenance: &Provenance,
    ) -> Result<PersonId, ScanError> {
        if let Some(existing) = self.recall(ctx, key) {
            return Ok(existing);
        }
        let claimed = self.remember(ctx, key.clone(), minted_pid);
        if claimed == minted_pid {
            let person = Person::new(minted_pid, ctx.tenant, Some(display.to_string()));
            self.graph
                .upsert_person(ctx.tenant, &person, provenance)
                .await?;
        }
        Ok(claimed)
    }
}

/// The result of a name-discovery attempt.
enum Discovery {
    Found {
        candidate: IdentityCandidate,
        source: SourceId,
    },
    NotFound,
    Unavailable {
        source: SourceId,
        u: Unavailable,
    },
}

/// A provenance for the "no connector registered" degenerate case (still tagged, never bare).
fn placeholder_provenance(fctx: &FetchContext) -> Provenance {
    Provenance {
        source_id: domain::SourceKind::PublicWeb.source_id(),
        source_url: domain::SourceUrl::new("connector:unregistered").expect("static url"),
        source_authority: domain::SourceAuthority(0),
        captured_at: domain::Timestamp::new(fctx.clock.now()),
        method: domain::CaptureMethod::PublicWebFetch,
        extractor: domain::Extractor {
            name: "materializer".to_string(),
            version: domain::ExtractorVersion(1),
        },
        confidence: Confidence::certain(),
        raw_sha256: None,
        final_url: None,
        http_status: None,
        content_type: None,
    }
}

#[async_trait]
impl NodeMaterializer for AcquisitionMaterializer {
    fn requires_explicit_root(&self) -> bool {
        false
    }

    fn supported_sources(&self) -> Option<Vec<SourceId>> {
        Some(
            self.connectors
                .iter()
                .map(|c| c.source().source_id())
                .collect(),
        )
    }

    async fn resolve_root(
        &self,
        ctx: &MaterializeCtx,
        root_id: PersonId,
    ) -> Result<RootResolution, ScanError> {
        match self.discover(ctx, &ctx.name).await? {
            Discovery::Found { candidate, .. } => {
                let person = Person::new(root_id, ctx.tenant, Some(candidate.display.clone()));
                self.graph
                    .upsert_person(ctx.tenant, &person, &candidate.provenance)
                    .await?;
                // Bind the candidate's identity keys (display + handle) AND the queried name so the
                // page owner resolves back to root regardless of its extracted key shape.
                self.seed_candidate_keys(ctx, root_id, &candidate);
                self.remember(ctx, Self::display_key(&ctx.name), root_id);
                self.write_candidate_evidence(ctx, root_id, &candidate)
                    .await?;
                Ok(RootResolution::Resolved)
            }
            Discovery::NotFound => {
                // The sources are reachable but nobody matched: the scan proceeds over a root that
                // carries EXPLICIT not-found evidence (absence ≠ clean, but the source worked).
                let fctx = self.fetch_ctx(ctx);
                let person = Person::new(root_id, ctx.tenant, Some(ctx.name.clone()));
                let prov = placeholder_provenance(&fctx);
                self.graph.upsert_person(ctx.tenant, &person, &prov).await?;
                self.remember(ctx, Self::display_key(&ctx.name), root_id);
                self.write_datum(
                    ctx,
                    root_id,
                    Field::Other(CAPTURE_FIELD.into()),
                    DatumValue::Unavailable(domain::UnavailableReason::NotFound),
                    Confidence::certain(),
                    prov,
                )
                .await?;
                Ok(RootResolution::Resolved)
            }
            Discovery::Unavailable { source, u } => Ok(RootResolution::Unavailable {
                source,
                http_status: u.provenance.http_status,
                note: unavailable_note(&u),
            }),
        }
    }

    async fn materialize(&self, ctx: &MaterializeCtx, node: PersonId) -> Result<(), ScanError> {
        let golden = self
            .graph
            .golden(ctx.tenant, SubjectRef::Person(node))
            .await?;

        // Seed the resolution map with the node's own display key so extracted entities that ARE
        // this person map back onto it instead of minting a duplicate.
        let display = golden_text(&golden, |f| matches!(f, Field::Name));
        if let Some(name) = &display {
            self.remember(ctx, Self::display_key(name), node);
        }

        // Fetch targets (url, source, discovery snippet): recorded profile URLs first; else discover.
        let mut targets: Vec<(String, SourceId, Option<String>)> = golden_urls(&golden)
            .into_iter()
            .map(|(u, s)| (u, s, None))
            .collect();
        targets.truncate(self.cfg.max_captures_per_node);
        if targets.is_empty() {
            let Some(name) = display else {
                // No identity evidence at all — explicit, never a silent skip.
                return self.write_not_found(ctx, node).await;
            };
            match self.discover(ctx, &name).await? {
                Discovery::Found { candidate, source } => {
                    self.seed_candidate_keys(ctx, node, &candidate);
                    self.write_candidate_evidence(ctx, node, &candidate).await?;
                    // The search-engine snippet is often the only JS-free view of the person (and of
                    // walled socials) — feed it to the extractor alongside the page's metadata.
                    let snippet = candidate.summary.clone();
                    targets.push((candidate.url.clone(), source, snippet));
                }
                Discovery::NotFound => {
                    return self.write_not_found(ctx, node).await;
                }
                Discovery::Unavailable { u, .. } => {
                    // A node-level (non-root) discovery outage is not a scan terminal: record it.
                    return self.write_unavailable(ctx, node, &u).await;
                }
            }
        }

        for (url, source, snippet) in targets {
            self.capture_and_extract(ctx, node, &url, &source, snippet.as_deref())
                .await?;
        }
        Ok(())
    }

    async fn scan_finished(&self, tenant: TenantId, scan_id: ScanId) {
        // Drop this scan's entity-resolution entries so the long-lived process does not accumulate
        // one map entry per discovered entity (incl. candidate names) forever.
        let mut map = self.resolved.lock().expect("resolution map lock");
        map.retain(|(t, s, _), _| !(*t == tenant && *s == scan_id));
    }
}

/// The first golden text value for a matching field.
fn golden_text(golden: &[GoldenDatum], matches: impl Fn(&Field) -> bool) -> Option<String> {
    golden.iter().find_map(|gd| {
        if !matches(&gd.datum.field) {
            return None;
        }
        match &gd.datum.value {
            DatumValue::Text(t) => Some(t.clone()),
            DatumValue::Normalized { raw, .. } => Some(raw.clone()),
            DatumValue::Unavailable(_) => None,
        }
    })
}

/// All recorded profile URLs, strongest evidence first (confidence desc, then url), each with the
/// source that discovered it.
fn golden_urls(golden: &[GoldenDatum]) -> Vec<(String, SourceId)> {
    let mut urls: Vec<(f64, String, SourceId)> = golden
        .iter()
        .filter(|gd| matches!(&gd.datum.field, Field::Other(o) if &**o == PROFILE_URL_FIELD))
        .filter_map(|gd| match &gd.datum.value {
            DatumValue::Text(url) => Some((
                gd.datum.confidence.value(),
                url.clone(),
                gd.datum.provenance.source_id.clone(),
            )),
            _ => None,
        })
        .collect();
    urls.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    urls.into_iter().map(|(_, url, src)| (url, src)).collect()
}

/// Assemble the LLM extraction evidence from EVERY captured signal — an optional search-engine
/// snippet, the connector's structured metadata (`cap.datums`: OpenGraph / `<meta description>` /
/// JSON-LD), and the parsed body — so a JS-rendered SPA (empty body, rich meta) still yields real
/// data. Deterministic order; blank parts dropped. This is the acquisition-coverage fix: extracting
/// over the body text alone silently loses the highest-value sources (SEO metadata + SERP snippets
/// for walled socials), where search engines have already rendered the JS for us.
fn evidence_text(cap: &RawCapture, discovery: Option<&str>) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(s) = discovery {
        let s = s.trim();
        if !s.is_empty() {
            parts.push(s.to_string());
        }
    }
    for d in &cap.datums {
        if let Some(t) = meta_prose(&d.value) {
            parts.push(t);
        }
    }
    let body = cap.full_text.full_text.trim();
    if !body.is_empty() {
        parts.push(body.to_string());
    }
    parts.join("\n\n")
}

/// Keep a prose metadata value (a bio sentence the LLM can decompose); drop image paths, bare urls,
/// and tiny tokens (og:image, twitter:card, etc.).
fn meta_prose(v: &DatumValue) -> Option<String> {
    let t = match v {
        DatumValue::Text(t) => t.as_str(),
        DatumValue::Normalized { normalized, .. } => normalized.as_str(),
        DatumValue::Unavailable(_) => return None,
    }
    .trim();
    (t.len() > 12 && t.contains(' ') && !t.starts_with('/') && !t.starts_with("http"))
        .then(|| t.to_string())
}

/// The content address of an extraction text (drives the extraction-run idempotency key).
fn sha256_of(s: &str) -> Sha256Digest {
    use sha2::{Digest, Sha256};
    Sha256Digest::from_bytes(Sha256::digest(s.as_bytes()).into())
}

/// A short, non-PII note for an unavailability (the snake_case datum reason).
fn unavailable_note(u: &Unavailable) -> String {
    serde_json::to_value(u.reason.to_datum_reason())
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "unavailable".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::value::datum::ValidInterval;
    use domain::{
        CaptureMethod, Extractor, ExtractorVersion, FullText, RawRef, SourceUrl, Timestamp,
    };
    use time::macros::datetime;

    fn prov() -> Provenance {
        Provenance {
            source_id: SourceId::new("public_web").unwrap(),
            source_url: SourceUrl::new("https://example.test").unwrap(),
            source_authority: domain::SourceAuthority(50),
            captured_at: Timestamp::new(datetime!(2020-01-01 0:00 UTC)),
            method: CaptureMethod::PublicWebFetch,
            extractor: Extractor {
                name: "structured_meta".into(),
                version: ExtractorVersion(1),
            },
            confidence: Confidence::certain(),
            raw_sha256: None,
            final_url: None,
            http_status: None,
            content_type: None,
        }
    }

    fn meta_datum(field: Field, value: &str) -> Datum {
        Datum {
            id: DatumId(uuid::Uuid::from_u128(9)),
            tenant: TenantId(uuid::Uuid::from_u128(1)),
            subject: SubjectRef::Person(PersonId(uuid::Uuid::from_u128(2))),
            field,
            value: DatumValue::Text(value.to_string()),
            polarity: Polarity::Asserted,
            confidence: Confidence::certain(),
            provenance: prov(),
            source_span: None,
            valid_time: ValidInterval {
                from: Timestamp::new(datetime!(2020-01-01 0:00 UTC)),
                to: None,
            },
        }
    }

    fn cap(body: &str, datums: Vec<Datum>) -> RawCapture {
        RawCapture {
            raw: RawRef {
                sha256: sha256_of("raw"),
                bytes_len: 0,
                content_type: None,
            },
            full_text: FullText {
                raw_sha256: sha256_of("raw"),
                full_text: body.to_string(),
                full_text_sha256: sha256_of(body),
                lang: None,
                byte_len: body.len() as u64,
            },
            datums,
            provenance: prov(),
        }
    }

    // The acquisition-coverage fix (verified live on "Divyesh Bine"): the LLM must see the SERP
    // snippet + the page's structured metadata, not the (SPA-empty) body alone.
    #[test]
    fn evidence_text_unions_snippet_meta_and_body_and_filters_noise() {
        let datums = vec![
            meta_datum(
                Field::Other("og:description".into()),
                "Software Engineer @ DigitalFence. Two-time founder.",
            ),
            meta_datum(Field::Other("og:image".into()), "/og-image.png"), // noise: dropped
        ];
        let text = evidence_text(
            &cap("Divyesh Bine — Portfolio", datums),
            Some("Final-year CS at Osmania University"),
        );
        assert!(
            text.contains("Osmania University"),
            "SERP snippet included: {text}"
        );
        assert!(text.contains("DigitalFence"), "structured meta included");
        assert!(text.contains("Portfolio"), "body included");
        assert!(
            !text.contains("og-image.png"),
            "image path filtered as non-prose"
        );
    }

    #[test]
    fn evidence_text_falls_back_to_body_when_no_meta_or_snippet() {
        // The seeded-graph path (no structured meta, no snippet) is byte-unchanged: body only.
        let text = evidence_text(&cap("just the body", Vec::new()), None);
        assert_eq!(text, "just the body");
    }

    #[test]
    fn meta_prose_keeps_bios_drops_urls_and_tokens() {
        assert!(meta_prose(&DatumValue::Text("Software Engineer @ DigitalFence".into())).is_some());
        assert!(meta_prose(&DatumValue::Text("/og-image.png".into())).is_none());
        assert!(meta_prose(&DatumValue::Text("https://x.test/a".into())).is_none());
        assert!(meta_prose(&DatumValue::Text("summary".into())).is_none()); // no space, short
        assert_eq!(
            meta_prose(&DatumValue::Normalized {
                raw: "R".into(),
                normalized: "final year student".into()
            })
            .as_deref(),
            Some("final year student")
        );
    }
}
