//! `render_graph_contract` golden — locks the byte-stable wire form of the shared graph contract
//! (the CLI/API parity mechanism). Covers the load-bearing shape: provenance + confidence on every
//! datum and edge (the recording seam), a byte-offset `source_span` passed through UNCHANGED, a
//! green-ring `report` ref, a drawn-but-unexpanded `boundary` node, deterministic `(person_id)` /
//! `(from,to,id)` ordering, and an explicit terminal `stopped` reason. The scan-integrated
//! `ScanService::graph()` (repo-hydrated) reuses this exact renderer in P6-C.

use application::{GraphView, GraphViewNode, ReportRef, render_graph_contract};
use domain::{
    Confidence, Datum, DatumId, DatumValue, Edge, EdgeId, Field, PersonId, Polarity, Relation,
    ReportId, ScanId, ScanStopReason, SourceSpan, SubjectRef, TenantId, Timestamp, ValidInterval,
};
use testkit::{PersonBuilder, sample_provenance};
use time::macros::datetime;
use uuid::Uuid;

fn pid(n: u128) -> PersonId {
    PersonId(Uuid::from_u128(n))
}

fn valid() -> ValidInterval {
    ValidInterval {
        from: Timestamp::new(datetime!(2020-01-01 00:00:00 UTC)),
        to: None,
    }
}

fn datum(
    id: u128,
    tenant: TenantId,
    subject: PersonId,
    field: Field,
    value: &str,
    span: Option<SourceSpan>,
) -> Datum {
    Datum {
        id: DatumId(Uuid::from_u128(id)),
        tenant,
        subject: SubjectRef::Person(subject),
        field,
        value: DatumValue::Text(value.to_string()),
        polarity: Polarity::Asserted,
        confidence: Confidence::clamp(0.9),
        provenance: sample_provenance(),
        source_span: span,
        valid_time: valid(),
    }
}

fn golden(canonical: PersonId, datum: Datum) -> application::GoldenDatum {
    application::GoldenDatum { canonical, datum }
}

#[test]
fn render_graph_contract_golden() {
    let tenant = TenantId(Uuid::from_u128(0xA));
    let ada = pid(1);
    let boundary_node = pid(2);

    let ada_p = PersonBuilder::new(ada, tenant).build();
    let assoc_p = PersonBuilder::new(boundary_node, tenant).build();

    let edge = Edge::connect(
        EdgeId(Uuid::from_u128(0x300)),
        &ada_p,
        &assoc_p,
        Relation::Tagged,
        true,
        Confidence::clamp(0.8),
        sample_provenance(),
        None,
        valid(),
    )
    .expect("edge");

    let view = GraphView {
        scan_id: ScanId(Uuid::from_u128(0x5ca7)),
        root: ada,
        stopped: Some(ScanStopReason::Completed),
        nodes: vec![
            GraphViewNode {
                person_id: ada,
                canonical_id: ada,
                depth: 0,
                boundary: false,
                display: Some("Ada Lovelace".to_string()),
                report: Some(ReportRef {
                    report_id: ReportId(Uuid::from_u128(0x7)),
                    version: 1,
                }),
                golden: vec![
                    golden(
                        ada,
                        datum(
                            0x11,
                            tenant,
                            ada,
                            Field::Skill,
                            "mathematics",
                            Some(SourceSpan::new(4, 15, "mathematics").expect("span")),
                        ),
                    ),
                    golden(
                        ada,
                        datum(0x10, tenant, ada, Field::Name, "Ada Lovelace", None),
                    ),
                ],
            },
            GraphViewNode {
                person_id: boundary_node,
                canonical_id: boundary_node,
                depth: 1,
                boundary: true,
                display: None,
                report: None,
                golden: vec![],
            },
        ],
        edges: vec![edge],
    };

    let contract = render_graph_contract(&view);
    // sanity: nodes sorted by person_id; the recording seam is present on every datum.
    assert_eq!(contract.nodes[0].person_id, ada);
    assert!(
        contract.nodes[0]
            .data
            .iter()
            .all(|d| d.confidence.value() >= 0.0),
        "confidence present on every datum"
    );
    insta::assert_json_snapshot!("graph_contract", contract);
}

#[test]
fn render_surfaces_unavailable_and_orders_parallel_edges_by_id() {
    let tenant = TenantId(Uuid::from_u128(0xB));
    let a = pid(1);
    let b = pid(2);

    // An explicit `unavailable` datum must survive to the wire (absence != clean).
    let mut unavailable = datum(0x20, tenant, a, Field::Location, "ignored", None);
    unavailable.value = DatumValue::Unavailable(domain::UnavailableReason::SourceBlocked);

    let a_p = PersonBuilder::new(a, tenant).build();
    let b_p = PersonBuilder::new(b, tenant).build();
    let mk_edge = |id: u128| {
        Edge::connect(
            EdgeId(Uuid::from_u128(id)),
            &a_p,
            &b_p,
            Relation::Tagged,
            true,
            Confidence::clamp(0.7),
            sample_provenance(),
            None,
            valid(),
        )
        .expect("edge")
    };

    let view = GraphView {
        scan_id: ScanId(Uuid::from_u128(0x1)),
        root: a,
        stopped: None, // still running -> explicit null, not a silent terminal
        nodes: vec![GraphViewNode {
            person_id: a,
            canonical_id: a,
            depth: 0,
            boundary: false,
            display: None,
            report: None,
            golden: vec![golden(a, unavailable)],
        }],
        // two parallel edges, inserted out of id order -> renderer sorts by (from, to, id).
        edges: vec![mk_edge(0x22), mk_edge(0x21)],
    };

    let contract = render_graph_contract(&view);
    assert!(
        matches!(contract.nodes[0].data[0].value, DatumValue::Unavailable(_)),
        "an unavailable datum is surfaced explicitly on the wire"
    );
    let edge_ids: Vec<_> = contract.edges.iter().map(|e| e.id.0.as_u128()).collect();
    assert_eq!(edge_ids, vec![0x21, 0x22], "parallel edges sorted by id");
    assert!(
        contract.stopped.is_none(),
        "running scan -> explicit null stopped"
    );
}
