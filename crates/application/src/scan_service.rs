//! `ScanService` — the async orchestrator that drives the pure domain [`ScanFrontier`] and publishes
//! the ordered scan-lifecycle event stream ("the UI reflects processes"). All determinism-sensitive
//! logic stays pure + in the domain (the frontier BFS, the `StoppedReason`); this layer sequences
//! the frontier, sources associates from the graph, renders per-person reports, consults the
//! `PolicyGate` associate-expansion rail (surfaced as a NON-silent `ScanStopped{PolicyGated}`, never
//! decided at the edge), and maps the terminal [`ScanOutcome`] to the wire [`ScanStopReason`] exactly
//! once. Two phases: `start` (validate + persist `Running` + return id — the driving adapter spawns
//! `run` on its runtime, so a client disconnect never aborts the scan) and `run` (execute + publish).
//!
//! Scope note (documented boundary): `run` sources each node's associates from
//! `PersonGraphRepo::expansion_neighbors` (the graph as source of truth; seeded in tests exactly as
//! P2's suites seed it). The LIVE acquisition→graph-write→recursion pipeline (AGENTS §10 S2/S3) is
//! the one remaining un-built path; P6 delivers everything downstream of a materialized graph —
//! streaming, reporting, parity-rendering, gating, and persisting it over HTTP.

use std::collections::BTreeSet;
use std::sync::Arc;

use domain::{
    Clock, Confidence, Datum, DatumValue, Depth, ExpansionMode, Field, IdGenerator, MergeRouting,
    NeighborRef, PersonId, ScanBudget, ScanConfig, ScanEvent, ScanFrontier, ScanId, ScanOutcome,
    ScanStopReason, SourceId, StaticExpansionPolicy, StoppedReason, SubjectRef, TenantId,
    Timestamp, frontier::FrontierStep,
};

use crate::actor::Actor;
use crate::error::RepoError;
use crate::policy::PolicyGate;
use crate::policy::profile::Decision;
use crate::ports::AccessLog;
use crate::ports::access_log::{AccessAction, AccessEntry};
use crate::ports::event_bus::{EventBus, Seq};
use crate::ports::person_graph::{GoldenDatum, PersonGraphRepo};
use crate::ports::report_repo::ReportRepo;
use crate::ports::scan_repo::{ScanRecord, ScanRepo, ScanStatus};
use crate::report_service::ReportService;

/// The maximum accepted scan depth (a bounded, non-silent limit).
pub const MAX_DEPTH: u16 = 6;

/// A scan request (config-as-command). `root` is the candidate node in the graph the frontier seeds
/// from (name→root resolution is the acquisition path; P6 takes an explicit candidate).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanCommand {
    /// The owning tenant.
    pub tenant: TenantId,
    /// The candidate node to seed the frontier from.
    pub root: PersonId,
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
    /// The pure frontier rejected a transition (a programming/orchestration error, never silent).
    #[error("frontier error: {0}")]
    Frontier(String),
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
    reports: ReportService,
}

impl ScanService {
    /// Wire the service from injected ports + seams.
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
        let scan_id = ScanId(self.ids.next_id());
        self.scans
            .insert_running(&ScanRecord {
                id: scan_id,
                tenant: cmd.tenant,
                name: cmd.name.clone(),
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
    /// persist the terminal reason + snapshot watermark. Events are published ONLY from this single
    /// loop in deterministic frontier order.
    pub async fn run(&self, scan_id: ScanId, cmd: &ScanCommand) -> Result<ScanOutcome, ScanError> {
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

        let root = self.graph.canonical(tenant, cmd.root).await?;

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

        // Recording seam (on in every profile): who initiated the scan over which subject.
        self.audit(tenant, &cmd.actor, SubjectRef::Person(root), profile)
            .await?;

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

                    self.publish(ScanEvent::PersonResolved {
                        scan_id,
                        person_id: item.node,
                        canonical_id,
                        confidence: Confidence::certain(),
                        via: MergeRouting::NoMerge,
                        merged_from: Vec::new(),
                        occurred_at: self.now(),
                    })
                    .await?;

                    // Render + persist a report version for the materialized person; ReportReady's
                    // {report_id, version} come from that persisted row (the green-ring signal).
                    let golden = self
                        .graph
                        .golden(tenant, SubjectRef::Person(canonical_id))
                        .await?;
                    let display = golden_display(&golden);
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

        self.scans
            .set_stopped(tenant, scan_id, &reason, stopped_seq)
            .await?;
        Ok(outcome)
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

/// The golden display name (the `Name` datum's text), if present.
fn golden_display(golden: &[GoldenDatum]) -> Option<String> {
    golden.iter().find_map(|gd| match &gd.datum {
        Datum {
            field: Field::Name,
            value: DatumValue::Text(t),
            ..
        } => Some(t.clone()),
        _ => None,
    })
}
