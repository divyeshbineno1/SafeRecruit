#![allow(dead_code)] // shared across test binaries; each uses a subset.
//! Shared offline harness for the P6 ScanService tests: seed the Ada cohort into the in-memory
//! person-graph, wire a ScanService with a RecordingEventBus + in-memory scan/report repos under a
//! chosen policy profile, all over deterministic Clock/IdGenerator seams. Distinct id bases keep the
//! service-minted ids (scan/report) from colliding with the repo's and the fixture's.

use std::sync::Arc;

use application::{
    Actor, GraphMaterializer, PersonGraphRepo, PolicyGate, ProfileGate, ScanCommand, ScanService,
};
use domain::{
    Clock, Depth, IdGenerator, PolicyProfile, ScanBudget, ScanId, ScanStopReason, SourceId,
};
use testkit::{
    AdaFixture, InMemoryAccessLog, InMemoryPersonGraphRepo, InMemoryReportRepo, InMemoryScanRepo,
    RecordingEventBus, SeqIdGenerator, TestClock, sample_provenance,
};
use time::macros::datetime;

/// A wired, seeded scan harness.
pub struct Harness {
    pub svc: ScanService,
    pub bus: Arc<RecordingEventBus>,
    pub scans: Arc<InMemoryScanRepo>,
    pub reports: Arc<InMemoryReportRepo>,
    pub graph: Arc<InMemoryPersonGraphRepo>,
    pub fixture: AdaFixture,
    pub cmd: ScanCommand,
}

impl Harness {
    /// Start + run the scan, returning the persisted scan id and the terminal reason.
    pub async fn run(&self) -> (ScanId, ScanStopReason) {
        let scan_id = self.svc.start(&self.cmd).await.expect("start");
        let reason = self.svc.run(scan_id, &self.cmd).await.expect("run");
        (scan_id, reason)
    }

    /// Start + run with an overridden depth/budget; returns the persisted scan id.
    pub async fn run_with(&self, depth: Depth, budget: ScanBudget) -> ScanId {
        let cmd = ScanCommand {
            depth,
            budget,
            ..self.cmd.clone()
        };
        let scan_id = self.svc.start(&cmd).await.expect("start");
        self.svc.run(scan_id, &cmd).await.expect("run");
        scan_id
    }
}

async fn seed(repo: &InMemoryPersonGraphRepo, f: &AdaFixture) {
    let prov = sample_provenance();
    repo.upsert_person(f.tenant, &f.ada, &prov)
        .await
        .expect("seed ada");
    for a in &f.associates {
        repo.upsert_person(f.tenant, a, &prov)
            .await
            .expect("seed associate");
    }
    for d in &f.datums {
        repo.upsert_datum(f.tenant, d).await.expect("seed datum");
    }
    for e in &f.edges {
        repo.add_edge(f.tenant, e).await.expect("seed edge");
    }
}

/// Build a seeded harness under `profile` at depth 1 with an ample budget.
pub async fn harness(profile: PolicyProfile) -> Harness {
    let clock: Arc<dyn Clock> = Arc::new(TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC)));
    // Three distinct id bases: fixture Mint (1_577_836_800_000), repo, and service — no uuid clash.
    let repo_ids: Arc<dyn IdGenerator> =
        Arc::new(SeqIdGenerator::starting_at(1_700_000_000_000, 0));
    let svc_ids: Arc<dyn IdGenerator> = Arc::new(SeqIdGenerator::starting_at(1_600_000_000_000, 0));

    let graph = Arc::new(InMemoryPersonGraphRepo::new(clock.clone(), repo_ids));
    let fixture = AdaFixture::build();
    seed(&graph, &fixture).await;

    let bus = Arc::new(RecordingEventBus::new());
    let scans = Arc::new(InMemoryScanRepo::new());
    let reports = Arc::new(InMemoryReportRepo::new());
    let gate: Arc<dyn PolicyGate> = Arc::new(ProfileGate::from_profile(profile));
    let access = Arc::new(InMemoryAccessLog::new());

    let svc = ScanService::new(
        graph.clone(),
        scans.clone(),
        reports.clone(),
        bus.clone(),
        gate,
        access,
        clock,
        svc_ids,
        Arc::new(GraphMaterializer),
    );

    let cmd = ScanCommand {
        tenant: fixture.tenant,
        root: Some(fixture.ada_id()),
        name: "Ada Lovelace".to_string(),
        depth: Depth(1),
        budget: ScanBudget(100),
        sources: vec![SourceId::new("public_web").expect("source")],
        actor: Actor::new("recruiter"),
    };

    Harness {
        svc,
        bus,
        scans,
        reports,
        graph,
        fixture,
        cmd,
    }
}
