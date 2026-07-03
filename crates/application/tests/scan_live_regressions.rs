//! Regression tests for the P6-E adversarial-review findings (each fixed with a test that fails on
//! the pre-fix code): re-scan idempotency must not drop graph writes, a handle-bearing page owner
//! must not fork onto a duplicate, org/location entities must not become expandable person
//! associates, the SourceUnavailable terminal must still audit, and the scan-scoped resolution map
//! must be evicted at the terminal.

use std::sync::Arc;

use application::{
    AccessLog, AcquisitionMaterializer, Actor, MaterializeConfig, PersonGraphRepo, PipelineConfig,
    PipelineParts, PolicyGate, ProfileGate, ScanCommand, ScanService, SourceConnector,
};
use domain::{
    Clock, Confidence, Depth, EntityKind, ExtractedEntity, FetchUnavailableReason, Field,
    IdGenerator, LocalId, Platform, Polarity, Relation, ScanBudget, ScanId, ScanStopReason,
    SourceId, SourceSpan, SubjectRef, TenantId,
};
use domain::{
    Coverage, DriftProvenance, PassAOutput, PassBOutput, RawDatum, RawEdge, compute_coverage,
};
use testkit::{
    FakeChunker, FakeEnricher, InMemoryAccessLog, InMemoryExtractionRepo, InMemoryPersonGraphRepo,
    InMemoryRawStore, InMemoryReportRepo, InMemoryScanRepo, RecordingEventBus, ScriptedConnector,
    ScriptedPage, SeqIdGenerator, TestClock, sample_drift,
};
use time::macros::datetime;

const URL: &str = "https://example.test/ada";
const TENANT: u128 = 0x7E0A;

fn tenant() -> TenantId {
    TenantId(uuid::Uuid::from_u128(TENANT))
}

/// Build a Pass A output over `text`: entities `(display, kind, platform, handle)` + datums
/// `(subject_local_1based, field, value)` whose spans are the exact `value` substrings of `text`.
fn pass_a(
    text: &str,
    entities: &[(&str, EntityKind, Option<Platform>, Option<&str>)],
    datums: &[(u32, Field, &str)],
) -> PassAOutput {
    let entities: Vec<ExtractedEntity> = entities
        .iter()
        .enumerate()
        .map(|(i, (display, kind, platform, handle))| ExtractedEntity {
            local_id: LocalId(i as u32 + 1),
            kind: kind.clone(),
            display: (*display).to_string(),
            platform: platform.clone(),
            handle: handle.map(str::to_string),
        })
        .collect();
    let raw: Vec<RawDatum> = datums
        .iter()
        .map(|(subj, field, value)| {
            let start = text.find(value).expect("datum value present in text");
            RawDatum {
                subject_local_id: LocalId(*subj),
                field: field.clone(),
                value: (*value).to_string(),
                value_normalized: None,
                span: SourceSpan::new(start, start + value.len(), *value).expect("span"),
                confidence: Confidence::clamp(0.9),
                polarity: Polarity::Asserted,
            }
        })
        .collect();
    let mapped: Vec<SourceSpan> = raw.iter().map(|d| d.span.clone()).collect();
    let coverage: Coverage = compute_coverage(text, &mapped, true);
    PassAOutput {
        entities,
        datums: raw,
        residual: vec![],
        coverage,
    }
}

fn edge(text: &str, src: u32, dst: u32, relation: Relation, quote: &str) -> RawEdge {
    let start = text.find(quote).expect("edge quote present in text");
    RawEdge {
        src_local_id: LocalId(src),
        dst_local_id: LocalId(dst),
        relation,
        directed: true,
        span: SourceSpan::new(start, start + quote.len(), quote).expect("span"),
        confidence: Confidence::clamp(0.8),
    }
}

/// A wired live stack sharing one materializer + graph across scans (mirrors the api singleton).
struct Live {
    svc: ScanService,
    graph: Arc<InMemoryPersonGraphRepo>,
    access: Arc<InMemoryAccessLog>,
    materializer: Arc<AcquisitionMaterializer>,
}

fn wire(
    profile: domain::PolicyProfile,
    pass_a: PassAOutput,
    pass_b: PassBOutput,
    connector: ScriptedConnector,
) -> Live {
    let clock: Arc<dyn Clock> = Arc::new(TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC)));
    let repo_ids: Arc<dyn IdGenerator> =
        Arc::new(SeqIdGenerator::starting_at(1_700_000_000_000, 0));
    let svc_ids: Arc<dyn IdGenerator> = Arc::new(SeqIdGenerator::starting_at(1_600_000_000_000, 0));
    let acq_ids: Arc<dyn IdGenerator> = Arc::new(SeqIdGenerator::starting_at(1_650_000_000_000, 0));

    let graph = Arc::new(InMemoryPersonGraphRepo::new(clock.clone(), repo_ids));
    let gate: Arc<dyn PolicyGate> = Arc::new(ProfileGate::from_profile(profile));
    let connectors: Vec<Arc<dyn SourceConnector>> = vec![Arc::new(connector)];
    let parts = PipelineParts {
        enricher: Arc::new(FakeEnricher::scripted(pass_a, pass_b, drift())),
        chunker: Arc::new(FakeChunker),
        extraction: Arc::new(InMemoryExtractionRepo::new()),
        config: PipelineConfig::default(),
    };
    let materializer = Arc::new(AcquisitionMaterializer::new(
        connectors,
        graph.clone(),
        parts,
        gate.clone(),
        clock.clone(),
        acq_ids,
        MaterializeConfig::default(),
    ));
    let access = Arc::new(InMemoryAccessLog::new());
    let svc = ScanService::new(
        graph.clone(),
        Arc::new(InMemoryScanRepo::new()),
        Arc::new(InMemoryReportRepo::new()),
        Arc::new(RecordingEventBus::new()),
        gate,
        access.clone(),
        clock,
        svc_ids,
        materializer.clone(),
    );
    Live {
        svc,
        graph,
        access,
        materializer,
    }
}

fn drift() -> DriftProvenance {
    sample_drift()
}

fn name_cmd() -> ScanCommand {
    ScanCommand {
        tenant: tenant(),
        root: None,
        name: "Ada Lovelace".to_string(),
        depth: Depth(1),
        budget: ScanBudget(100),
        sources: vec![SourceId::new("public_web").unwrap()],
        actor: Actor::new("recruiter"),
    }
}

const ADA_TEXT: &str = "Ada Lovelace is a mathematician at the Analytical Engine Company. She collaborated with Charles Babbage.";

/// Discoverable Ada whose page captures ADA_TEXT; Babbage is findable nowhere.
fn ada_connector() -> ScriptedConnector {
    ScriptedConnector::new(Arc::new(InMemoryRawStore::new()))
        .with_candidates(
            "Ada Lovelace",
            vec![("Ada Lovelace".to_string(), URL.to_string(), 0.95)],
        )
        .with_candidates("Charles Babbage", vec![])
        .with_page(URL, ScriptedPage::Body(ADA_TEXT.as_bytes().to_vec()))
}

async fn count_datums(l: &Live, scan_id: ScanId, person: uuid::Uuid) -> usize {
    let golden = l
        .graph
        .golden(tenant(), SubjectRef::Person(domain::PersonId(person)))
        .await
        .unwrap();
    let _ = scan_id;
    golden.len()
}

/// FIX A: re-scanning the same name/page (a fresh root id, extraction content-deduped) must still
/// materialize a NON-EMPTY graph for the new root — never a silent empty via the run's idempotency.
#[tokio::test]
async fn a_rescan_of_the_same_page_still_materializes_the_new_root() {
    let entities = &[
        ("Ada Lovelace", EntityKind::Person, None, None),
        ("Charles Babbage", EntityKind::Person, None, None),
    ];
    let datums = &[
        (1u32, Field::Name, "Ada Lovelace"),
        (1, Field::Employer, "Analytical Engine Company"),
        (2, Field::Name, "Charles Babbage"),
    ];
    let pb = PassBOutput {
        edges: vec![edge(
            ADA_TEXT,
            1,
            2,
            Relation::Other("collaborated".into()),
            "collaborated with Charles Babbage",
        )],
    };
    let l = wire(
        domain::PolicyProfile::Dev,
        pass_a(ADA_TEXT, entities, datums),
        pb,
        ada_connector(),
    );

    // Scan 1.
    let id1 = l.svc.start(&name_cmd()).await.unwrap();
    assert_eq!(
        l.svc.run(id1, &name_cmd()).await.unwrap(),
        ScanStopReason::Completed
    );
    let (g1, _) = l.svc.graph(tenant(), id1, &Actor::new("r")).await.unwrap();
    assert_eq!(g1.nodes.len(), 2, "scan 1: Ada + Babbage");
    let root1 = g1.root;

    // Scan 2 — same name, same page bytes (extraction run dedupes), a NEW root id.
    let id2 = l.svc.start(&name_cmd()).await.unwrap();
    assert_eq!(
        l.svc.run(id2, &name_cmd()).await.unwrap(),
        ScanStopReason::Completed
    );
    let (g2, _) = l.svc.graph(tenant(), id2, &Actor::new("r")).await.unwrap();
    assert_ne!(g2.root, root1, "a fresh root id");
    assert_eq!(
        g2.nodes.len(),
        2,
        "scan 2 must re-materialize a full graph, NOT a silent empty: {:?}",
        g2.nodes.iter().map(|n| &n.display).collect::<Vec<_>>()
    );
    assert_eq!(
        g2.edges.len(),
        1,
        "the collaboration edge is written for scan 2"
    );
    assert!(
        g2.nodes[0].data.iter().any(|d| d.field == "employer"),
        "the new root carries the extracted employer datum"
    );
}

/// FIX B: a page owner surfaced with a platform+handle (h-key) must resolve to the scanned node,
/// not fork onto a duplicate person that orphans all the page's datums/edges.
#[tokio::test]
async fn a_handle_bearing_owner_resolves_to_the_node_not_a_duplicate() {
    // The owner entity's display differs from the candidate name AND it carries a handle -> its
    // subject key is h-shaped, missing the display seed. Pre-fix this forks a duplicate.
    let text = "Augusta King writes as @lovelace about mathematics.";
    let entities = &[(
        "Augusta King",
        EntityKind::Person,
        Some(Platform::X),
        Some("lovelace"),
    )];
    let datums = &[
        (1u32, Field::Name, "Augusta King"),
        (1, Field::Skill, "mathematics"),
    ];
    let connector = ScriptedConnector::new(Arc::new(InMemoryRawStore::new()))
        .with_candidates(
            "Ada Lovelace",
            vec![("Ada Lovelace".to_string(), URL.to_string(), 0.95)],
        )
        .with_page(URL, ScriptedPage::Body(text.as_bytes().to_vec()));
    let l = wire(
        domain::PolicyProfile::Dev,
        pass_a(text, entities, datums),
        PassBOutput { edges: vec![] },
        connector,
    );
    let id = l.svc.start(&name_cmd()).await.unwrap();
    l.svc.run(id, &name_cmd()).await.unwrap();
    let (g, _) = l.svc.graph(tenant(), id, &Actor::new("r")).await.unwrap();
    assert_eq!(
        g.nodes.len(),
        1,
        "the handle owner must be the single scanned node, not a duplicate: {:?}",
        g.nodes.iter().map(|n| &n.display).collect::<Vec<_>>()
    );
    let root = &g.nodes[0];
    assert!(
        root.data.iter().any(|d| d.field == "skill"),
        "the page's datums attach to the node, not an orphan duplicate: {:?}",
        root.data
    );
    assert!(root.report.is_some(), "the node is materialized + reported");
}

/// FIX C: an extracted Organization entity must NOT become a graph person the frontier expands as
/// an associate; the person→org edge is dropped (the employer survives as a datum).
#[tokio::test]
async fn an_organization_entity_is_not_expanded_as_an_associate_person() {
    let text = "Ada Lovelace works at the Analytical Engine Company on mathematics.";
    let entities = &[
        ("Ada Lovelace", EntityKind::Person, None, None),
        (
            "Analytical Engine Company",
            EntityKind::Organization,
            None,
            None,
        ),
    ];
    let datums = &[
        (1u32, Field::Name, "Ada Lovelace"),
        (1, Field::Employer, "Analytical Engine Company"),
        // A datum whose subject is the ORG entity — must be dropped (not attached to a pseudo-node).
        (2, Field::Location, "Analytical Engine Company"),
    ];
    let pb = PassBOutput {
        edges: vec![edge(
            text,
            1,
            2,
            Relation::Employs,
            "works at the Analytical Engine Company",
        )],
    };
    let connector = ScriptedConnector::new(Arc::new(InMemoryRawStore::new()))
        .with_candidates(
            "Ada Lovelace",
            vec![("Ada Lovelace".to_string(), URL.to_string(), 0.95)],
        )
        .with_page(URL, ScriptedPage::Body(text.as_bytes().to_vec()));
    let l = wire(
        domain::PolicyProfile::Dev,
        pass_a(text, entities, datums),
        pb,
        connector,
    );
    let id = l.svc.start(&name_cmd()).await.unwrap();
    l.svc.run(id, &name_cmd()).await.unwrap();
    let (g, _) = l.svc.graph(tenant(), id, &Actor::new("r")).await.unwrap();
    assert_eq!(
        g.nodes.len(),
        1,
        "only the person is a node — the org is NOT a pseudo-person: {:?}",
        g.nodes.iter().map(|n| &n.display).collect::<Vec<_>>()
    );
    assert_eq!(
        g.edges.len(),
        0,
        "the person->org edge is dropped (employer is a datum, not a graph edge)"
    );
    assert!(
        g.nodes[0].data.iter().any(|d| d.field == "employer"),
        "the employer info survives as a datum on the person"
    );
}

/// FIX D: a scan that stops at the SourceUnavailable terminal must still write the initiation audit
/// entry — the recording seam is never skipped.
#[tokio::test]
async fn source_unavailable_terminal_still_writes_the_audit_seam() {
    let connector = ScriptedConnector::new(Arc::new(InMemoryRawStore::new()))
        .with_search_unavailable(FetchUnavailableReason::RateLimited {
            host: "searxng.test".to_string(),
            retry_after: None,
        });
    let l = wire(
        domain::PolicyProfile::Dev,
        pass_a(ADA_TEXT, &[], &[]),
        PassBOutput { edges: vec![] },
        connector,
    );
    let id = l.svc.start(&name_cmd()).await.unwrap();
    let reason = l.svc.run(id, &name_cmd()).await.unwrap();
    assert!(matches!(reason, ScanStopReason::SourceUnavailable { .. }));

    let entries = l
        .access
        .query(
            tenant(),
            application::AccessFilter {
                actor: Some("recruiter".to_string()),
                action: Some(application::AccessAction::View),
            },
        )
        .await
        .unwrap();
    assert!(
        !entries.is_empty(),
        "the scan initiation is audited even on the SourceUnavailable terminal"
    );
    let _ = id;
}

/// FIX E: the scan-scoped entity-resolution map is evicted at the terminal — no per-scan leak in a
/// long-lived process.
#[tokio::test]
async fn the_resolution_map_is_evicted_after_each_scan() {
    let entities = &[("Ada Lovelace", EntityKind::Person, None, None)];
    let datums = &[(1u32, Field::Name, "Ada Lovelace")];
    let l = wire(
        domain::PolicyProfile::Dev,
        pass_a(ADA_TEXT, entities, datums),
        PassBOutput { edges: vec![] },
        ada_connector(),
    );
    let id = l.svc.start(&name_cmd()).await.unwrap();
    l.svc.run(id, &name_cmd()).await.unwrap();
    assert_eq!(
        l.materializer.resolution_entries(),
        0,
        "the map is drained at the terminal — no cross-scan leak"
    );
    // A second scan is unaffected by the (now empty) map.
    let id2 = l.svc.start(&name_cmd()).await.unwrap();
    l.svc.run(id2, &name_cmd()).await.unwrap();
    assert_eq!(l.materializer.resolution_entries(), 0);
    let n = count_datums(
        &l,
        id2,
        l.svc
            .graph(tenant(), id2, &Actor::new("r"))
            .await
            .unwrap()
            .0
            .root
            .0,
    )
    .await;
    assert!(n > 0, "the second scan still materializes");
}
