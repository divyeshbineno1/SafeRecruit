//! `EnrichmentPipeline` — the Pass A -> (rebase + byte-verify) -> Pass B -> dedup -> coverage-gate
//! re-pass -> post-extraction stages -> redaction -> persist orchestration. Pure orchestration over
//! the ports (enricher, chunker, policy gate, extraction repo, ids); deterministic under the injected
//! seams, so the ada goldens are byte-stable. Every failure resolves to an explicit `unavailable`
//! datum or an `EnrichmentStop` — never a panic, never a silent empty.

use std::collections::BTreeMap;
use std::sync::Arc;

use domain::value::datum::{Field, ValidInterval};
use domain::{
    Confidence, Coverage, Datum, DatumId, DatumValue, DedupKey, Edge, EdgeId, EnrichmentStop,
    ExtractedEntity, ExtractionRunId, Extractor, ExtractorVersion, IdGenerator, LocalId, PersonId,
    Polarity, Provenance, RawDatum, Relation, SourceSpan, SpanVerdict, SubjectKey, SubjectRef,
    Timestamp, UnavailableReason, compute_coverage, dedup_key, rebase_span, residual_complement,
    subject_key, to_datum_unavailable, verify_span,
};

use crate::policy::PolicyGate;
use crate::ports::{
    ChunkContext, Chunker, EnricherError, EnrichmentStage, ExtractionRepo, ExtractionRunRecord,
    LLMEnricher, RunDatum, RunEdge,
};

use super::{EnrichmentInput, EnrichmentOutcome, EnrichmentRunCtx, PipelineConfig, ResolvedEntity};

/// A datum accumulated pre-mint (id/provenance assigned at finalize), keyed for cross-chunk dedup.
struct PendingDatum {
    person_id: PersonId,
    field: Field,
    value: String,
    value_normalized: Option<String>,
    span: SourceSpan,
    verdict: SpanVerdict,
    confidence: Confidence,
    polarity: Polarity,
}

/// An edge accumulated pre-mint.
struct PendingEdge {
    src: PersonId,
    dst: PersonId,
    relation: Relation,
    directed: bool,
    span: SourceSpan,
    verdict: SpanVerdict,
    confidence: Confidence,
}

/// The mutable accumulators threaded through the chunk loop + re-passes.
#[derive(Default)]
struct Acc {
    key_to_person: BTreeMap<SubjectKey, PersonId>,
    entities: Vec<ResolvedEntity>,
    pending: BTreeMap<DedupKey, PendingDatum>,
    edges: BTreeMap<String, PendingEdge>,
    mapped: Vec<SourceSpan>,
    self_reported_complete: bool,
    unavailable: Vec<UnavailableReason>,
}

/// The three-pass extraction pipeline. Holds only `Arc<dyn ...>` ports + config, so it is cheap to
/// clone and trivial to wire with fakes in tests.
pub struct EnrichmentPipeline {
    enricher: Arc<dyn LLMEnricher>,
    chunker: Arc<dyn Chunker>,
    gate: Arc<dyn PolicyGate>,
    repo: Arc<dyn ExtractionRepo>,
    ids: Arc<dyn IdGenerator>,
    stages: Vec<Arc<dyn EnrichmentStage>>,
    cfg: PipelineConfig,
}

impl EnrichmentPipeline {
    /// Wire the pipeline. `stages` are post-extraction refinements (empty in P4). Time-stamping of
    /// the run (`tx_from`/`created_tx`) is the repo adapter's concern (its own injected `Clock`);
    /// datum valid-time comes from the capture provenance, so the pipeline needs no clock.
    #[must_use]
    pub fn new(
        enricher: Arc<dyn LLMEnricher>,
        chunker: Arc<dyn Chunker>,
        gate: Arc<dyn PolicyGate>,
        repo: Arc<dyn ExtractionRepo>,
        ids: Arc<dyn IdGenerator>,
        stages: Vec<Arc<dyn EnrichmentStage>>,
        cfg: PipelineConfig,
    ) -> Self {
        Self {
            enricher,
            chunker,
            gate,
            repo,
            ids,
            stages,
            cfg,
        }
    }

    /// Run one extraction over `input.full_text`, persist it idempotently, and return the projection.
    pub async fn run(
        &self,
        input: EnrichmentInput,
    ) -> Result<EnrichmentOutcome, crate::error::EnrichmentError> {
        let drift = self.enricher.drift();

        // Pre-LLM redaction (offset-preserving; a no-op borrow under dev). We verify spans against
        // the SAME text the model saw (`verify_text`), which is byte-identical to `full_text`.
        let redacted = self.gate.pre_llm_redact(&input.full_text);
        let verify_text: &str = &redacted.text;
        let mut withheld = redacted.withheld;

        let mut acc = Acc {
            self_reported_complete: true,
            ..Acc::default()
        };
        let mut stopped: Option<EnrichmentStop> = None;

        // --- main pass over the planned chunks ---
        for chunk in self.chunker.plan(verify_text) {
            let ctx = self.chunk_ctx(&input, &chunk.text, chunk.global_offset_base);
            match self.pass_a(&ctx, &mut acc, verify_text).await {
                Ok(entities) => {
                    // Pass B over the same chunk's entities (best-effort; a failure is recorded but
                    // does not abort — edges are secondary to datums). ANY failure, incl. Truncated
                    // (whose to_cause() is None), becomes an explicit `unavailable` datum so the
                    // dropped edges leave an evidence trail (never a silent drop; AGENTS §8).
                    if let Err(e) = self.pass_b(&ctx, &mut acc, &entities, verify_text).await {
                        let reason = e.to_cause().map_or(UnavailableReason::SourceBlocked, |c| {
                            to_datum_unavailable(&c)
                        });
                        acc.unavailable.push(reason);
                    }
                    if self.cfg.enable_critique {
                        let _ = self.critique(&ctx, &mut acc).await;
                    }
                }
                Err(e) => stopped = Some(self.on_pass_failure(&e, &mut acc)),
            }
        }

        // --- coverage-gate: bounded re-pass over the uncovered residual regions ---
        let coverage = self
            .coverage_gate(&input, verify_text, &mut acc, &mut stopped)
            .await;

        // Residual is the complement of the mapped spans -> losslessness holds by construction.
        let residual = residual_complement(verify_text, &acc.mapped);

        // --- finalize: mint ids + build domain datums/edges ---
        let valid_from = input.base_provenance.captured_at;
        let mut run_datums = self.finalize_datums(&input, &mut acc, valid_from);
        let run_edges = self.finalize_edges(&input, &acc, valid_from);
        run_datums.extend(self.finalize_unavailable(&input, &acc, valid_from));

        // --- post-extraction stages (extensibility seam; empty in P4) ---
        let mut run_ctx = EnrichmentRunCtx {
            tenant_id: input.tenant_id,
            drift: drift.clone(),
            entities: std::mem::take(&mut acc.entities),
            datums: run_datums,
            edges: run_edges,
            residual,
        };
        for stage in &self.stages {
            stage.apply(&mut run_ctx).await?;
        }

        // --- post-extraction redaction (drop protected-class datums; no-op under dev) ---
        let verdicts: BTreeMap<DatumId, SpanVerdict> = run_ctx
            .datums
            .iter()
            .map(|rd| (rd.datum.id, rd.verdict))
            .collect();
        let datums_only: Vec<Datum> = run_ctx.datums.into_iter().map(|rd| rd.datum).collect();
        let post = self.gate.post_extract_redact(datums_only);
        withheld.extend(post.withheld);
        let kept: Vec<RunDatum> = post
            .kept
            .into_iter()
            .map(|datum| {
                let verdict = verdicts
                    .get(&datum.id)
                    .copied()
                    .unwrap_or(SpanVerdict::NotFound);
                RunDatum { datum, verdict }
            })
            .collect();

        // --- persist (idempotent by drift key) ---
        let record = ExtractionRunRecord {
            run_id: ExtractionRunId(self.ids.next_id()),
            raw_sha256: input.raw_sha256,
            full_text_sha256: input.full_text_sha256,
            drift: drift.clone(),
            coverage,
            stopped: stopped.clone(),
            provenance: input.base_provenance.clone(),
        };
        let persisted = self
            .repo
            .persist_extraction(
                input.tenant_id,
                &record,
                &kept,
                &run_ctx.edges,
                &run_ctx.residual,
            )
            .await?;

        Ok(EnrichmentOutcome {
            run_id: persisted.run_id,
            entities: run_ctx.entities,
            datums: kept.into_iter().map(|rd| rd.datum).collect(),
            edges: run_ctx.edges.into_iter().map(|re| re.edge).collect(),
            residual: run_ctx.residual,
            coverage,
            drift,
            stopped,
            withheld,
        })
    }

    fn chunk_ctx(&self, input: &EnrichmentInput, text: &str, base: usize) -> ChunkContext {
        ChunkContext {
            tenant_id: input.tenant_id,
            chunk_text: Arc::from(text),
            global_offset_base: base,
            lang: input.lang.clone(),
            // A stable per-(document, chunk) prompt-cache key (no hashing needed in the app layer).
            prompt_cache_key: format!("{}:{}", input.full_text_sha256.to_hex(), base),
        }
    }

    /// Pass A: resolve entities, then rebase + byte-verify + dedup each datum. Returns the chunk's
    /// entities (for Pass B). An enricher error propagates (the caller records it as `unavailable`).
    async fn pass_a(
        &self,
        ctx: &ChunkContext,
        acc: &mut Acc,
        verify_text: &str,
    ) -> Result<Vec<ExtractedEntity>, EnricherError> {
        let out = self.enricher.extract_pass_a(ctx).await?;
        let mut local: BTreeMap<LocalId, (PersonId, SubjectKey)> = BTreeMap::new();
        for e in &out.entities {
            let key = subject_key(e);
            let pid = self.resolve_entity(acc, e, &key);
            local.insert(e.local_id.clone(), (pid, key));
        }
        for rd in &out.datums {
            if let Some((pid, key)) = local.get(&rd.subject_local_id) {
                self.ingest_datum(acc, ctx.global_offset_base, rd, key, *pid, verify_text);
            }
            // A datum referencing an unknown local entity is dropped (never fabricated a subject).
        }
        if !out.coverage.self_reported_complete {
            acc.self_reported_complete = false;
        }
        Ok(out.entities)
    }

    /// Pass B: rebase + verify each edge; NotFound edges are dropped (their span falls into residual).
    async fn pass_b(
        &self,
        ctx: &ChunkContext,
        acc: &mut Acc,
        entities: &[ExtractedEntity],
        verify_text: &str,
    ) -> Result<(), EnricherError> {
        let out = self.enricher.extract_pass_b(ctx, entities).await?;
        let mut local: BTreeMap<LocalId, PersonId> = BTreeMap::new();
        for e in entities {
            if let Some(pid) = acc.key_to_person.get(&subject_key(e)) {
                local.insert(e.local_id.clone(), *pid);
            }
        }
        for re in &out.edges {
            let (Some(&src), Some(&dst)) =
                (local.get(&re.src_local_id), local.get(&re.dst_local_id))
            else {
                continue;
            };
            let span = rebase_span(&re.span, ctx.global_offset_base);
            let verdict = verify_span(verify_text, &span, &self.cfg.fuzzy);
            if verdict == SpanVerdict::NotFound {
                continue;
            }
            acc.mapped.push(span.clone());
            let key = format!("{}\u{1}{}\u{1}{:?}", src.0, dst.0, re.relation);
            acc.edges.entry(key).or_insert(PendingEdge {
                src,
                dst,
                relation: re.relation.clone(),
                directed: re.directed,
                span,
                verdict,
                confidence: re.confidence,
            });
        }
        Ok(())
    }

    /// Pass C: critique the low-confidence band; upheld=false halves confidence, else adopt the
    /// critic's adjusted confidence. Each low datum is tagged with a DISTINCT index (its
    /// `subject_local_id`) so a verdict maps back to the EXACT pending datum — not merely the first
    /// one sharing a field, which would misapply a verdict across different subjects/values.
    /// Best-effort (an error leaves the datums unchanged).
    async fn critique(&self, ctx: &ChunkContext, acc: &mut Acc) -> Result<(), EnricherError> {
        let low_keys: Vec<DedupKey> = acc
            .pending
            .iter()
            .filter(|(_, p)| p.confidence.value() < self.cfg.critique_band)
            .map(|(k, _)| k.clone())
            .collect();
        if low_keys.is_empty() {
            return Ok(());
        }
        let low: Vec<RawDatum> = low_keys
            .iter()
            .enumerate()
            .map(|(idx, k)| {
                let p = &acc.pending[k];
                RawDatum {
                    subject_local_id: LocalId(idx as u32),
                    field: p.field.clone(),
                    value: p.value.clone(),
                    value_normalized: p.value_normalized.clone(),
                    span: p.span.clone(),
                    confidence: p.confidence,
                    polarity: p.polarity,
                }
            })
            .collect();
        let verdicts = self.enricher.critique(ctx, &low).await?;
        for v in verdicts {
            if let Some(key) = low_keys.get(v.target.subject_local_id.0 as usize)
                && let Some(pd) = acc.pending.get_mut(key)
            {
                pd.confidence = if v.upheld {
                    v.adjusted_confidence
                } else {
                    Confidence::clamp(pd.confidence.value() * 0.5)
                };
            }
        }
        Ok(())
    }

    /// Get-or-mint the `PersonId` for an entity's stable cross-chunk key.
    fn resolve_entity(&self, acc: &mut Acc, e: &ExtractedEntity, key: &SubjectKey) -> PersonId {
        if let Some(&pid) = acc.key_to_person.get(key) {
            return pid;
        }
        let pid = PersonId(self.ids.next_id());
        acc.key_to_person.insert(key.clone(), pid);
        acc.entities.push(ResolvedEntity {
            person_id: pid,
            subject_key: key.clone(),
            entity: e.clone(),
        });
        pid
    }

    /// Rebase + byte-verify one datum; NotFound -> dropped to residual (never kept), else deduped
    /// into the BTreeMap keeping the higher-confidence claim on a collision (order-independent).
    fn ingest_datum(
        &self,
        acc: &mut Acc,
        base: usize,
        rd: &RawDatum,
        key: &SubjectKey,
        person_id: PersonId,
        verify_text: &str,
    ) {
        let span = rebase_span(&rd.span, base);
        let verdict = verify_span(verify_text, &span, &self.cfg.fuzzy);
        if verdict == SpanVerdict::NotFound {
            return; // fabricated / mislocated quote -> falls into residual_complement, never a datum
        }
        acc.mapped.push(span.clone());
        let dedup_value = rd
            .value_normalized
            .clone()
            .unwrap_or_else(|| rd.value.clone());
        let dk = dedup_key(key, &rd.field, &dedup_value);
        let pd = PendingDatum {
            person_id,
            field: rd.field.clone(),
            value: rd.value.clone(),
            value_normalized: rd.value_normalized.clone(),
            span,
            verdict,
            confidence: rd.confidence,
            polarity: rd.polarity,
        };
        match acc.pending.get(&dk) {
            Some(existing) if existing.confidence >= pd.confidence => {}
            _ => {
                acc.pending.insert(dk, pd);
            }
        }
    }

    fn on_pass_failure(&self, e: &EnricherError, acc: &mut Acc) -> EnrichmentStop {
        match e.to_cause() {
            Some(cause) => {
                acc.unavailable.push(to_datum_unavailable(&cause));
                EnrichmentStop::Unavailable { cause }
            }
            None => {
                // Truncated: no bigger-budget re-pass via the port (the adapter sizes
                // max_completion_tokens generously); record as unavailable evidence + Truncated stop.
                acc.unavailable.push(UnavailableReason::SourceBlocked);
                EnrichmentStop::Truncated
            }
        }
    }

    async fn coverage_gate(
        &self,
        input: &EnrichmentInput,
        verify_text: &str,
        acc: &mut Acc,
        stopped: &mut Option<EnrichmentStop>,
    ) -> Coverage {
        let mut passes: u8 = 0;
        loop {
            let coverage = compute_coverage(verify_text, &acc.mapped, acc.self_reported_complete);
            let below =
                !coverage.self_reported_complete && coverage.ratio() < self.cfg.coverage_floor;
            if !below || passes >= self.cfg.max_repasses {
                if below {
                    // Bounded re-passes exhausted below the floor -> explicit stop, never silent.
                    stopped.get_or_insert(EnrichmentStop::CoverageFloor {
                        ratio: coverage.ratio(),
                        passes,
                    });
                }
                return coverage;
            }
            passes += 1;
            // Re-run Pass A over each currently-uncovered residual region.
            for region in residual_complement(verify_text, &acc.mapped) {
                let Some(slice) = verify_text.get(region.span.start..region.span.end) else {
                    continue;
                };
                let ctx = self.chunk_ctx(input, slice, region.span.start);
                // A re-pass failure just leaves that region as residual (no new mapped spans).
                let _ = self.pass_a(&ctx, acc, verify_text).await;
            }
        }
    }

    fn finalize_datums(
        &self,
        input: &EnrichmentInput,
        acc: &mut Acc,
        valid_from: Timestamp,
    ) -> Vec<RunDatum> {
        std::mem::take(&mut acc.pending)
            .into_values()
            .map(|pd| {
                let value = match pd.value_normalized {
                    Some(n) => DatumValue::Normalized {
                        raw: pd.value,
                        normalized: n,
                    },
                    None => DatumValue::Text(pd.value),
                };
                let datum = Datum {
                    id: DatumId(self.ids.next_id()),
                    tenant: input.tenant_id,
                    subject: SubjectRef::Person(pd.person_id),
                    field: pd.field,
                    value,
                    polarity: pd.polarity,
                    confidence: pd.confidence,
                    provenance: datum_provenance(
                        &input.base_provenance,
                        "llm.pass_a",
                        pd.confidence,
                    ),
                    source_span: Some(pd.span),
                    valid_time: ValidInterval {
                        from: valid_from,
                        to: None,
                    },
                };
                RunDatum {
                    datum,
                    verdict: pd.verdict,
                }
            })
            .collect()
    }

    fn finalize_edges(
        &self,
        input: &EnrichmentInput,
        acc: &Acc,
        valid_from: Timestamp,
    ) -> Vec<RunEdge> {
        acc.edges
            .values()
            .map(|pe| {
                let edge = Edge {
                    id: EdgeId(self.ids.next_id()),
                    tenant: input.tenant_id,
                    src: pe.src,
                    dst: pe.dst,
                    relation: pe.relation.clone(),
                    directed: pe.directed,
                    confidence: pe.confidence,
                    provenance: datum_provenance(
                        &input.base_provenance,
                        "llm.pass_b",
                        pe.confidence,
                    ),
                    source_span: Some(pe.span.clone()),
                    valid_time: ValidInterval {
                        from: valid_from,
                        to: None,
                    },
                };
                RunEdge {
                    edge,
                    verdict: pe.verdict,
                }
            })
            .collect()
    }

    /// Build one `unavailable` datum per recorded failure, attached to a freshly-minted document
    /// subject. Absence is first-class evidence, never a silent drop.
    fn finalize_unavailable(
        &self,
        input: &EnrichmentInput,
        acc: &Acc,
        valid_from: Timestamp,
    ) -> Vec<RunDatum> {
        if acc.unavailable.is_empty() {
            return Vec::new();
        }
        let root = PersonId(self.ids.next_id());
        acc.unavailable
            .iter()
            .map(|&reason| RunDatum {
                datum: Datum {
                    id: DatumId(self.ids.next_id()),
                    tenant: input.tenant_id,
                    subject: SubjectRef::Person(root),
                    field: Field::Other("extraction".into()),
                    value: DatumValue::Unavailable(reason),
                    polarity: Polarity::Asserted,
                    confidence: Confidence::certain(),
                    provenance: datum_provenance(
                        &input.base_provenance,
                        "llm.pass_a",
                        Confidence::certain(),
                    ),
                    source_span: None,
                    valid_time: ValidInterval {
                        from: valid_from,
                        to: None,
                    },
                },
                verdict: SpanVerdict::NotFound,
            })
            .collect()
    }
}

/// Derive a per-datum provenance from the run base: same source/capture context, but the extractor is
/// the LLM pass and the confidence is the claim's. The exact model/prompt/schema fingerprint lives on
/// the `extraction_run` row (JOINed via `run_id`), not duplicated here.
fn datum_provenance(base: &Provenance, extractor: &str, confidence: Confidence) -> Provenance {
    Provenance {
        source_id: base.source_id.clone(),
        source_url: base.source_url.clone(),
        source_authority: base.source_authority,
        captured_at: base.captured_at,
        method: base.method,
        extractor: Extractor {
            name: extractor.to_string(),
            version: ExtractorVersion(1),
        },
        confidence,
        raw_sha256: base.raw_sha256,
        final_url: base.final_url.clone(),
        http_status: base.http_status,
        content_type: base.content_type.clone(),
    }
}
