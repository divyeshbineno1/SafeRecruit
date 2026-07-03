//! `ScanService` — the async orchestrator that drives the pure domain [`ScanFrontier`] and publishes
//! the ordered scan-lifecycle event stream ("the UI reflects processes"). All determinism-sensitive
//! logic stays pure + in the domain (the frontier BFS, the `StoppedReason`); this layer sequences
//! the frontier, sources associates from the graph, renders per-person reports, consults the
//! `PolicyGate` associate-expansion rail (surfaced as a NON-silent `ScanStopped{PolicyGated}`, never
//! decided at the edge), and maps the terminal [`ScanOutcome`] to the wire [`ScanStopReason`] exactly
//! once. Two phases: `start` (validate + persist `Running` + return id — the driving adapter spawns
//! `run` on its runtime, so a client disconnect never aborts the scan) and `run` (execute + publish).
//!
//! Node materialization is a Strategy ([`NodeMaterializer`]): [`GraphMaterializer`] treats the
//! graph as the source of truth (seeded fixtures, re-scans), while `AcquisitionMaterializer` runs
//! the LIVE name→candidates→fetch→extract→graph-write path (AGENTS §10 S2/S3) before each node's
//! `expansion_neighbors` read — so recursion walks edges the scan itself just discovered. The
//! materializer never publishes; all events come from this single deterministic loop.
//!
//! [`GraphMaterializer`]: crate::materialize::GraphMaterializer

use std::collections::BTreeSet;
use std::sync::Arc;

use domain::{
    Clock, Confidence, Datum, DatumValue, Depth, ExpansionMode, Field, IdGenerator, MergeRouting,
    NeighborRef, PersonId, ScanBudget, ScanConfig, ScanEvent, ScanFrontier, ScanId, ScanOutcome,
    ScanStopReason, SourceId, StaticExpansionPolicy, StoppedReason, SubjectRef, TenantId,
    Timestamp, frontier::FrontierStep,
};

use crate::actor::Actor;
use crate::contract::graph::{GraphContract, GraphView, GraphViewNode, render_graph_contract};
use crate::error::RepoError;
use crate::materialize::{MaterializeCtx, NodeMaterializer, RootResolution};
use crate::policy::PolicyGate;
use crate::policy::profile::Decision;
use crate::ports::AccessLog;
use crate::ports::access_log::{AccessAction, AccessEntry};
use crate::ports::event_bus::{EventBus, Seq};
use crate::ports::person_graph::{GoldenDatum, PersonGraphRepo};
use crate::ports::report_repo::{ReportRepo, ReportVersion};
use crate::ports::scan_repo::{ListScansQuery, ScanRecord, ScanRepo, ScanStatus};
use crate::report_service::ReportService;

/// The maximum accepted scan depth (a bounded, non-silent limit).
pub const MAX_DEPTH: u16 = 6;

/// A scan request (config-as-command). `root` is the candidate node the frontier seeds from —
/// explicit for a pre-identified candidate / re-scan, or `None` to resolve it live from `name`
/// via the wired [`NodeMaterializer`] (discovery → pick → persist).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanCommand {
    /// The owning tenant.
    pub tenant: TenantId,
    /// The candidate node to seed the frontier from; `None` = resolve from `name` (live path).
    pub root: Option<PersonId>,
    /// The queried name (recorded on the scan + `ScanStarted`).
    pub name: String,
    /// The configured max depth.
    pub depth: Depth,
    /// The expansion budget (max nodes expanded).
    pub budget: ScanBudget,
    /// The requested sources.
    pub sources: Vec<SourceId>,
    /// Who initiated the scan (audit).
    pub actor: Actor,
}

/// A scan orchestration failure (ACL-flattened — no adapter/domain-internal type leaks to the edge).
#[derive(thiserror::Error, Debug)]
#[non_exhaustive]
pub enum ScanError {
    /// The request failed validation (→ 400).
    #[error("invalid scan request: {0}")]
    Invalid(String),
    /// A persistence failure.
    #[error(transparent)]
    Repo(#[from] RepoError),
    /// The event bus rejected a publish.
    #[error("event bus error: {0}")]
    Events(String),
    /// An acquisition/extraction fault (connector or pipeline misconfiguration/programming error —
    /// mere unavailability is a VALUE recorded in the graph, never this).
    #[error("acquisition error: {0}")]
    Acquisition(String),
    /// The pure frontier rejected a transition (a programming/orchestration error, never silent).
    #[error("frontier error: {0}")]
    Frontier(String),
    /// The scan (or a subject within it) was not found (→ 404).
    #[error("scan not found")]
    NotFound,
}

impl ScanError {
    /// A stable, non-PII error code for the terminal `ScanStopped{Error}` on the failure path.
    fn code(&self) -> &'static str {
        match self {
            ScanError::Invalid(_) => "invalid_request",
            ScanError::Repo(_) => "repo_error",
            ScanError::Events(_) => "event_bus_error",
            ScanError::Acquisition(_) => "acquisition_error",
            ScanError::Frontier(_) => "frontier_error",
            ScanError::NotFound => "not_found",
        }
    }
}

/// The scan orchestration use-case.
pub struct ScanService {
    graph: Arc<dyn PersonGraphRepo>,
    scans: Arc<dyn ScanRepo>,
    events: Arc<dyn EventBus>,
    policy: Arc<dyn PolicyGate>,
    access_log: Arc<dyn AccessLog>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGenerator>,
    materializer: Arc<dyn NodeMaterializer>,
    reports: ReportService,
}

impl ScanService {
    /// Wire the service from injected ports + seams. `materializer` selects the node-materialization
    /// strategy: `GraphMaterializer` (graph as source of truth) or `AcquisitionMaterializer` (live).
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        graph: Arc<dyn PersonGraphRepo>,
        scans: Arc<dyn ScanRepo>,
        reports: Arc<dyn ReportRepo>,
        events: Arc<dyn EventBus>,
        policy: Arc<dyn PolicyGate>,
        access_log: Arc<dyn AccessLog>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGenerator>,
        materializer: Arc<dyn NodeMaterializer>,
    ) -> Self {
        let report_service = ReportService::new(reports, ids.clone(), clock.clone());
        Self {
            graph,
            scans,
            events,
            policy,
            access_log,
            clock,
            ids,
            materializer,
            reports: report_service,
        }
    }

    /// Phase one: validate, mint the scan id, persist a `Running` record, and return the id. The
    /// caller (an HTTP handler / CLI) spawns [`run`](Self::run) on its runtime so the scan is
    /// decoupled from any subscriber (a client disconnect never aborts it).
    pub async fn start(&self, cmd: &ScanCommand) -> Result<ScanId, ScanError> {
        if cmd.name.trim().is_empty() {
            return Err(ScanError::Invalid("name must be non-empty".to_string()));
        }
        if cmd.sources.is_empty() {
            return Err(ScanError::Invalid(
                "at least one source is required".to_string(),
            ));
        }
        if cmd.depth.0 > MAX_DEPTH {
            return Err(ScanError::Invalid(format!(
                "depth {} exceeds the maximum of {MAX_DEPTH}",
                cmd.depth.0
            )));
        }
        if cmd.root.is_none() && self.materializer.requires_explicit_root() {
            return Err(ScanError::Invalid(
                "root is required (no acquisition path is wired to resolve a name)".to_string(),
            ));
        }
        if let Some(supported) = self.materializer.supported_sources()
            && let Some(unknown) = cmd.sources.iter().find(|s| !supported.contains(s))
        {
            return Err(ScanError::Invalid(format!(
                "source {unknown:?} has no registered connector"
            )));
        }
        let scan_id = ScanId(self.ids.next_id());
        // A name-only scan pre-mints the root id; resolve_root later persists the discovered
        // candidate AS this id, so the record's root is never nullable and GET /graph never races
        // an absent root.
        let root = cmd.root.unwrap_or_else(|| PersonId(self.ids.next_id()));
        self.scans
            .insert_running(&ScanRecord {
                id: scan_id,
                tenant: cmd.tenant,
                name: cmd.name.clone(),
                root,
                depth: cmd.depth,
                sources: cmd.sources.clone(),
                status: ScanStatus::Running,
                stopped_reason: None,
                snapshot_at_seq: 0,
                created_at: self.now(),
            })
            .await?;
        Ok(scan_id)
    }

    /// Phase two: drive the frontier, publishing `ScanStarted` -> per-node
    /// `NodeExpanded`/`PersonResolved`/`ReportReady` -> exactly one terminal `ScanStopped`, then
    /// persist the terminal reason + snapshot watermark. Returns the terminal reason (the single
    /// mapped truth the record + stream agree on). On ANY orchestration failure the stream is
    /// STILL closed with an explicit `ScanStopped{Error}` and the record flipped stopped — a
    /// mid-scan failure is never a silent stop / stuck-Running row.
    pub async fn run(
        &self,
        scan_id: ScanId,
        cmd: &ScanCommand,
    ) -> Result<ScanStopReason, ScanError> {
        let result = self.orchestrate(scan_id, cmd).await;
        // Release the materializer's per-scan working state on EVERY terminal (success or error).
        self.materializer.scan_finished(cmd.tenant, scan_id).await;
        match result {
            Ok((reason, stopped_seq)) => {
                self.scans
                    .set_stopped(cmd.tenant, scan_id, &reason, stopped_seq)
                    .await?;
                Ok(reason)
            }
            Err(e) => {
                // Never a silent stop: emit an explicit terminal + persist it (best-effort — the
                // original error is what we return).
                let reason = ScanStopReason::Error {
                    code: e.code().to_string(),
                };
                let seq = self
                    .events
                    .publish(ScanEvent::ScanStopped {
                        scan_id,
                        reason: reason.clone(),
                        expanded_count: 0,
                        depth_reached: Depth(0),
                        occurred_at: self.now(),
                    })
                    .await
                    .unwrap_or(0);
                let _ = self
                    .scans
                    .set_stopped(cmd.tenant, scan_id, &reason, seq)
                    .await;
                Err(e)
            }
        }
    }

    /// The orchestration body: publishes the stream through the SUCCESS terminal and returns the
    /// terminal reason + terminal seq (without persisting — `run` owns `set_stopped` so the
    /// success and error paths persist exactly once).
    async fn orchestrate(
        &self,
        scan_id: ScanId,
        cmd: &ScanCommand,
    ) -> Result<(ScanStopReason, Seq), ScanError> {
        let tenant = cmd.tenant;
        let profile = self.policy.profile();

        // Adapt the application PolicyGate rail into a pure domain ExpansionPolicy (no `if` at the
        // edge): Allow => unrestricted; Block => gated (draws associates as boundary + terminates
        // with AssociateExpansionGated, mapped below to the wire PolicyGated{associate_expansion}).
        let mode = match self.policy.associate_expansion() {
            Decision::Allow => ExpansionMode::Allowed,
            Decision::Block => ExpansionMode::Gated { profile },
        };
        let expansion_policy = StaticExpansionPolicy(mode);

        let rec = self
            .scans
            .get(tenant, scan_id)
            .await?
            .ok_or(ScanError::NotFound)?;

        self.publish(ScanEvent::ScanStarted {
            scan_id,
            tenant_id: tenant,
            name: cmd.name.clone(),
            depth: cmd.depth,
            sources: cmd.sources.clone(),
            profile,
            occurred_at: self.now(),
        })
        .await?;

        // Recording seam (on in every profile): who initiated the scan over which subject. Written
        // BEFORE root resolution over the pre-minted `rec.root`, so even a scan that stops at the
        // SourceUnavailable terminal (below) leaves an audit trail — the seam is never skipped.
        self.audit(tenant, &cmd.actor, SubjectRef::Person(rec.root), profile)
            .await?;

        let ctx = MaterializeCtx {
            tenant,
            scan_id,
            name: cmd.name.clone(),
            sources: cmd.sources.clone(),
        };

        // Name-only scan: resolve + persist the root live. An unavailable discovery is the
        // explicit `SourceUnavailable` terminal — a well-formed [Started, Stopped] stream, never
        // a silent empty.
        if cmd.root.is_none() {
            match self.materializer.resolve_root(&ctx, rec.root).await? {
                RootResolution::Resolved => {}
                RootResolution::Unavailable {
                    source,
                    http_status,
                    note,
                } => {
                    let reason = ScanStopReason::SourceUnavailable {
                        source,
                        http_status,
                        note,
                    };
                    let stopped_seq = self
                        .publish(ScanEvent::ScanStopped {
                            scan_id,
                            reason: reason.clone(),
                            expanded_count: 0,
                            depth_reached: Depth(0),
                            occurred_at: self.now(),
                        })
                        .await?;
                    return Ok((reason, stopped_seq));
                }
            }
        }

        let root = self.graph.canonical(tenant, rec.root).await?;

        let mut frontier = ScanFrontier::new(
            ScanConfig {
                max_depth: cmd.depth,
                budget: cmd.budget,
                tenant,
            },
            root,
        );
        let mut max_depth_seen = Depth(0);

        let outcome = loop {
            match frontier.poll() {
                FrontierStep::Terminal(outcome) => break outcome,
                FrontierStep::Expand(item) => {
                    if item.depth > max_depth_seen {
                        max_depth_seen = item.depth;
                    }
                    // Live path: fetch + extract + graph-write THIS node before reading its
                    // associates, so recursion walks edges the scan itself just discovered.
                    // (GraphMaterializer: no-op — the graph is already the source of truth.)
                    self.materializer.materialize(&ctx, item.node).await?;
                    let neighbors = self.graph.expansion_neighbors(tenant, item.node).await?;

                    // Diff ready/boundary across the expansion to label each discovered neighbour
                    // ready-vs-boundary (drawn-but-unexpanded) for the NodeExpanded event.
                    let ready_before: BTreeSet<PersonId> =
                        frontier.ready_nodes().copied().collect();
                    let boundary_before: BTreeSet<PersonId> =
                        frontier.boundary().copied().collect();
                    frontier
                        .record_expansion(item.node, neighbors, &expansion_policy)
                        .map_err(|e| ScanError::Frontier(e.to_string()))?;
                    let ready_after: BTreeSet<PersonId> = frontier.ready_nodes().copied().collect();
                    let boundary_after: BTreeSet<PersonId> = frontier.boundary().copied().collect();

                    let mut refs: Vec<NeighborRef> =
                        ready_after
                            .difference(&ready_before)
                            .map(|&p| NeighborRef {
                                person_id: p,
                                canonical_id: p,
                                boundary: false,
                            })
                            .chain(boundary_after.difference(&boundary_before).map(|&p| {
                                NeighborRef {
                                    person_id: p,
                                    canonical_id: p,
                                    boundary: true,
                                }
                            }))
                            .collect();
                    refs.sort_by(|a, b| a.person_id.cmp(&b.person_id));
                    let discovered = refs.len() as u32;

                    let canonical_id = self.graph.canonical(tenant, item.node).await?;
                    let golden = self
                        .graph
                        .golden(tenant, SubjectRef::Person(canonical_id))
                        .await?;
                    let (display, name_confidence) = golden_name(&golden);

                    self.publish(ScanEvent::NodeExpanded {
                        scan_id,
                        person_id: item.node,
                        canonical_id,
                        depth: item.depth,
                        neighbors: refs,
                        discovered_neighbors: discovered,
                        budget_spent: frontier.expanded_count(),
                        budget_total: cmd.budget.0,
                        occurred_at: self.now(),
                    })
                    .await?;

                    // Resolution confidence is evidence-backed: the golden name datum's confidence
                    // (certain when no name evidence exists yet). No merges happen in P6 —
                    // cross-identity resolution is the future identity module — so via/merged_from
                    // stay honest: NoMerge / empty.
                    self.publish(ScanEvent::PersonResolved {
                        scan_id,
                        person_id: item.node,
                        canonical_id,
                        confidence: name_confidence,
                        via: MergeRouting::NoMerge,
                        merged_from: Vec::new(),
                        occurred_at: self.now(),
                    })
                    .await?;

                    // Render + persist a report version for the materialized person; ReportReady's
                    // {report_id, version} come from that persisted row (the green-ring signal).
                    let report = self
                        .reports
                        .render(tenant, scan_id, item.node, display.as_deref(), &golden)
                        .await?;
                    self.publish(ScanEvent::ReportReady {
                        scan_id,
                        person_id: item.node,
                        report_id: report.report_id,
                        version: report.version,
                        occurred_at: self.now(),
                    })
                    .await?;
                }
            }
        };

        let reason = map_stop_reason(&outcome, profile);
        // The terminal event's seq IS the snapshot watermark persisted for reconnect-reconcile.
        let stopped_seq = self
            .publish(ScanEvent::ScanStopped {
                scan_id,
                reason: reason.clone(),
                expanded_count: frontier.expanded_count(),
                depth_reached: max_depth_seen,
                occurred_at: self.now(),
            })
            .await?;

        Ok((reason, stopped_seq))
    }

    /// Hydrate the scan graph into the byte-stable wire contract (shared by GET /graph and the CLI —
    /// the parity mechanism). A node's scan-`boundary` = it was drawn but NOT expanded == no persisted
    /// report (`ReportRepo::exists`), so boundary derives from the same green-ring signal. Appends a
    /// `view` audit entry (recording seam). `None` scan (incl. cross-tenant) -> `NotFound` -> 404.
    pub async fn graph(
        &self,
        tenant: TenantId,
        scan_id: ScanId,
        actor: &Actor,
    ) -> Result<(GraphContract, Seq), ScanError> {
        let rec = self
            .scans
            .get(tenant, scan_id)
            .await?
            .ok_or(ScanError::NotFound)?;
        let snapshot_at_seq = rec.snapshot_at_seq;
        let profile = self.policy.profile();
        self.audit(tenant, actor, SubjectRef::Person(rec.root), profile)
            .await?;

        let root = self.graph.canonical(tenant, rec.root).await?;
        // Hydrate to depth+1 so the DRAWN-BUT-UNEXPANDED boundary layer (children of depth-cap /
        // budget-drained expanded nodes, at depth max_depth+1) is materialized — the frontier draws
        // it but a depth-capped `neighbors(root, depth)` BFS would silently truncate it.
        let reach = Depth(rec.depth.0.saturating_add(1));
        let neighborhood = self.graph.neighbors(tenant, root, reach).await?;
        let candidate_ids: Vec<PersonId> = neighborhood.nodes.iter().map(|n| n.person).collect();
        let all_edges = self.graph.edges_among(tenant, &candidate_ids).await?;

        // A node is IN the scan graph iff it was expanded (has a persisted report) OR is an immediate
        // neighbour of an expanded node (the boundary). This includes the depth-cap boundary AND
        // excludes graph nodes the scan never drew (children of budget-drained/unexpanded nodes).
        let mut adjacency: std::collections::BTreeMap<PersonId, BTreeSet<PersonId>> =
            std::collections::BTreeMap::new();
        for e in &all_edges {
            adjacency.entry(e.src).or_default().insert(e.dst);
            adjacency.entry(e.dst).or_default().insert(e.src);
        }
        let mut report_of: std::collections::BTreeMap<
            PersonId,
            Option<crate::contract::graph::ReportRef>,
        > = std::collections::BTreeMap::new();
        for n in &neighborhood.nodes {
            report_of.insert(
                n.person,
                self.reports.latest_ref(tenant, scan_id, n.person).await?,
            );
        }
        let is_expanded = |p: &PersonId| report_of.get(p).is_some_and(Option::is_some);

        let mut nodes = Vec::with_capacity(neighborhood.nodes.len());
        for n in &neighborhood.nodes {
            let expanded = is_expanded(&n.person);
            let drawn = expanded
                || n.person == root
                || adjacency
                    .get(&n.person)
                    .is_some_and(|nbrs| nbrs.iter().any(&is_expanded));
            if !drawn {
                continue; // a graph node the scan never drew — not silently included.
            }
            let golden = self
                .graph
                .golden(tenant, SubjectRef::Person(n.person))
                .await?;
            let display = golden_display(&golden);
            let report = report_of.get(&n.person).cloned().flatten();
            nodes.push(GraphViewNode {
                person_id: n.person,
                canonical_id: n.person,
                depth: n.depth,
                // scan-boundary = drawn-but-unexpanded = no persisted report for this scan.
                boundary: report.is_none(),
                display,
                golden,
                report,
            });
        }

        // Keep only edges among the final node set.
        let node_set: BTreeSet<PersonId> = nodes.iter().map(|n| n.person_id).collect();
        let edges = all_edges
            .into_iter()
            .filter(|e| node_set.contains(&e.src) && node_set.contains(&e.dst))
            .collect();

        let view = GraphView {
            scan_id,
            root,
            stopped: rec.stopped_reason,
            nodes,
            edges,
        };
        Ok((render_graph_contract(&view), snapshot_at_seq))
    }

    /// The versioned rendered report for `(scan, person)` (backs GET /scans/{id}/persons/{pid}/report).
    /// Appends a `view` audit entry (recording seam); `None` (incl. cross-tenant) -> 404.
    pub async fn report(
        &self,
        tenant: TenantId,
        scan_id: ScanId,
        person: PersonId,
        actor: &Actor,
    ) -> Result<Option<ReportVersion>, ScanError> {
        self.audit(
            tenant,
            actor,
            SubjectRef::Person(person),
            self.policy.profile(),
        )
        .await?;
        Ok(self.reports.latest(tenant, scan_id, person).await?)
    }

    /// A tenant-scoped, newest-first scan list (backs GET /scans).
    pub async fn list(
        &self,
        tenant: TenantId,
        query: ListScansQuery,
    ) -> Result<Vec<ScanRecord>, ScanError> {
        Ok(self.scans.list(tenant, query).await?)
    }

    /// Whether `scan_id` belongs to `tenant` (the tenant-scope gate the tenant-BLIND event bus needs
    /// before a subscribe — a cross-tenant subscribe must 404, never leak another tenant's stream).
    pub async fn owns_scan(&self, tenant: TenantId, scan_id: ScanId) -> Result<bool, ScanError> {
        Ok(self.scans.get(tenant, scan_id).await?.is_some())
    }

    /// The scan's snapshot watermark (the `X-Snapshot-Seq` resume cursor); `None` if unknown/cross-tenant.
    pub async fn snapshot_seq(
        &self,
        tenant: TenantId,
        scan_id: ScanId,
    ) -> Result<Option<Seq>, ScanError> {
        Ok(self
            .scans
            .get(tenant, scan_id)
            .await?
            .map(|r| r.snapshot_at_seq))
    }

    /// A cheap liveness probe for /healthz (a tenant-scoped scan-repo ping).
    pub async fn ping(&self, tenant: TenantId) -> Result<(), ScanError> {
        Ok(self.scans.ping(tenant).await?)
    }

    /// The active policy profile (for the health PolicyView the UI reflects).
    #[must_use]
    pub fn profile(&self) -> domain::PolicyProfile {
        self.policy.profile()
    }

    /// Whether associate expansion is allowed under the active profile (PolicyView).
    #[must_use]
    pub fn expansion_allowed(&self) -> bool {
        self.policy.associate_expansion() == Decision::Allow
    }

    /// Whether face-match is allowed under the active profile (PolicyView).
    #[must_use]
    pub fn face_match_allowed(&self) -> bool {
        self.policy.face_match_allowed()
    }

    async fn publish(&self, ev: ScanEvent) -> Result<Seq, ScanError> {
        self.events
            .publish(ev)
            .await
            .map_err(|e| ScanError::Events(e.to_string()))
    }

    async fn audit(
        &self,
        tenant: TenantId,
        actor: &Actor,
        subject: SubjectRef,
        profile: domain::PolicyProfile,
    ) -> Result<(), ScanError> {
        self.access_log
            .record(
                tenant,
                AccessEntry {
                    actor: actor.id().to_string(),
                    action: AccessAction::View,
                    subject: Some(subject),
                    predicate: None,
                    policy_profile: profile,
                    at: self.now(),
                },
            )
            .await
            .map_err(ScanError::from)
    }

    fn now(&self) -> Timestamp {
        Timestamp::new(self.clock.now())
    }
}

/// Map the pure frontier terminal to the wire `ScanStopReason` — the ONLY place this mapping lives.
fn map_stop_reason(outcome: &ScanOutcome, profile: domain::PolicyProfile) -> ScanStopReason {
    match outcome {
        ScanOutcome::Completed => ScanStopReason::Completed,
        ScanOutcome::Stopped(StoppedReason::DepthReached { max_depth }) => {
            ScanStopReason::DepthReached { depth: *max_depth }
        }
        ScanOutcome::Stopped(StoppedReason::BudgetExhausted { budget, expanded }) => {
            ScanStopReason::BudgetExhausted {
                spent: *expanded,
                budget: budget.0,
            }
        }
        ScanOutcome::Stopped(StoppedReason::AssociateExpansionGated { profile: gated }) => {
            ScanStopReason::PolicyGated {
                rail: "associate_expansion".to_string(),
                profile: *gated,
                detail: format!("associate expansion gated under the {profile:?} profile"),
            }
        }
    }
}

/// A human-readable display string from a datum value: plain text, or the normalized form of a
/// `Normalized{raw,normalized}` (live LLM extraction emits `Normalized`, not `Text`). `Unavailable`
/// has no display.
fn value_display(value: &DatumValue) -> Option<String> {
    match value {
        DatumValue::Text(t) => Some(t.clone()),
        DatumValue::Normalized { normalized, .. } => Some(normalized.clone()),
        DatumValue::Unavailable(_) => None,
    }
}

/// The golden display name (the `Name` datum's value), if present.
fn golden_display(golden: &[GoldenDatum]) -> Option<String> {
    golden.iter().find_map(|gd| match &gd.datum {
        Datum {
            field: Field::Name,
            value,
            ..
        } => value_display(value),
        _ => None,
    })
}

/// The golden display name + its evidence confidence (`certain` when no name evidence exists yet —
/// e.g. a freshly-drawn node before any capture landed).
fn golden_name(golden: &[GoldenDatum]) -> (Option<String>, Confidence) {
    golden
        .iter()
        .find_map(|gd| match &gd.datum {
            Datum {
                field: Field::Name,
                value,
                confidence,
                ..
            } => value_display(value).map(|d| (Some(d), *confidence)),
            _ => None,
        })
        .unwrap_or((None, Confidence::certain()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use domain::value::datum::ValidInterval;
    use domain::{DatumId, PersonId, Provenance, SourceId, SourceUrl, TenantId, Timestamp};
    use time::macros::datetime;

    fn golden(field: Field, value: DatumValue, conf: f64) -> GoldenDatum {
        let pid = PersonId(uuid::Uuid::from_u128(1));
        GoldenDatum {
            canonical: pid,
            datum: Datum {
                id: DatumId(uuid::Uuid::from_u128(2)),
                tenant: TenantId(uuid::Uuid::from_u128(3)),
                subject: SubjectRef::Person(pid),
                field,
                value,
                polarity: domain::Polarity::Asserted,
                confidence: Confidence::new(conf).unwrap(),
                provenance: Provenance {
                    source_id: SourceId::new("public_web").unwrap(),
                    source_url: SourceUrl::new("https://example.test").unwrap(),
                    source_authority: domain::SourceAuthority(50),
                    captured_at: Timestamp::new(datetime!(2020-01-01 0:00 UTC)),
                    method: domain::CaptureMethod::PublicWebFetch,
                    extractor: domain::Extractor {
                        name: "llm.pass_a".into(),
                        version: domain::ExtractorVersion(1),
                    },
                    confidence: Confidence::certain(),
                    raw_sha256: None,
                    final_url: None,
                    http_status: None,
                    content_type: None,
                },
                source_span: None,
                valid_time: ValidInterval {
                    from: Timestamp::new(datetime!(2020-01-01 0:00 UTC)),
                    to: None,
                },
            },
        }
    }

    // Regression (live scan on "Divyesh Bine"): the display name must resolve from a `Normalized`
    // name datum, not only `Text` — live LLM extraction emits `Normalized{raw,normalized}`.
    #[test]
    fn golden_display_resolves_a_normalized_name() {
        let g = vec![golden(
            Field::Name,
            DatumValue::Normalized {
                raw: "Divyesh Bine".into(),
                normalized: "Divyesh Bine".into(),
            },
            0.99,
        )];
        assert_eq!(golden_display(&g).as_deref(), Some("Divyesh Bine"));
        let (name, conf) = golden_name(&g);
        assert_eq!(name.as_deref(), Some("Divyesh Bine"));
        assert!((conf.value() - 0.99).abs() < 1e-9);
    }

    #[test]
    fn golden_display_still_resolves_plain_text_and_skips_unavailable() {
        let text = vec![golden(Field::Name, DatumValue::Text("Ada".into()), 1.0)];
        assert_eq!(golden_display(&text).as_deref(), Some("Ada"));
        let unavail = vec![golden(
            Field::Name,
            DatumValue::Unavailable(domain::UnavailableReason::NotFound),
            1.0,
        )];
        assert_eq!(golden_display(&unavail), None);
    }
}
