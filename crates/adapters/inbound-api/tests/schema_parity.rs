//! Locks the served `/schema/events.json` + `/schema/graph.json` mirror types to the DOMAIN wire
//! form, byte-for-byte: every domain value must (a) deserialize into its adapter-side mirror and
//! re-serialize to identical bytes (any domain wire change — added/renamed/removed field, changed
//! casing — breaks this test instead of drifting silently), and (b) validate against the served
//! JSON Schema. The schemas themselves are golden-locked so P7's generated Zod can't drift.

use application::contract::graph::{GraphView, GraphViewNode, ReportRef, render_graph_contract};
use application::ports::person_graph::GoldenDatum;
use domain::value::datum::ValidInterval;
use domain::{
    CaptureMethod, Confidence, Datum, DatumId, DatumValue, Depth, Edge, EdgeId, Extractor,
    ExtractorVersion, Field, MergeRouting, NeighborRef, PersonId, Polarity, PolicyProfile,
    Provenance, Relation, ReportId, ScanEvent, ScanId, ScanStopReason, Sha256Digest,
    SourceAuthority, SourceId, SourceSpan, SourceUrl, SubjectRef, TenantId, Timestamp,
    UnavailableReason,
};
use inbound_api::schema::{events_schema_json, graph_schema_json, wire};
use time::macros::datetime;
use uuid::Uuid;

fn uid(n: u128) -> Uuid {
    Uuid::from_u128(n)
}

fn ts() -> Timestamp {
    Timestamp::new(datetime!(2020-01-01 00:00:00 UTC))
}

/// A provenance with EVERY optional populated (exercises the skip_serializing_if mirrors).
fn full_provenance() -> Provenance {
    Provenance {
        source_id: SourceId::new("public_web").unwrap(),
        source_url: SourceUrl::new("https://example.test/subject").unwrap(),
        source_authority: SourceAuthority(50),
        captured_at: ts(),
        method: CaptureMethod::BrowserRender,
        extractor: Extractor {
            name: "llm.pass_a".to_string(),
            version: ExtractorVersion(1),
        },
        confidence: Confidence::new(0.87).unwrap(),
        raw_sha256: Some(Sha256Digest::from_hex(&"ab".repeat(32)).unwrap()),
        final_url: Some("https://example.test/subject?utm=x".to_string()),
        http_status: Some(200),
        content_type: Some("text/html; charset=utf-8".to_string()),
    }
}

/// A provenance with every optional ABSENT (the fields must not appear on the wire at all).
fn minimal_provenance() -> Provenance {
    Provenance {
        raw_sha256: None,
        final_url: None,
        http_status: None,
        content_type: None,
        method: CaptureMethod::PublicWebFetch,
        confidence: Confidence::certain(),
        ..full_provenance()
    }
}

fn all_stop_reasons() -> Vec<ScanStopReason> {
    vec![
        ScanStopReason::Completed,
        ScanStopReason::DepthReached { depth: Depth(3) },
        ScanStopReason::BudgetExhausted {
            spent: 100,
            budget: 100,
        },
        ScanStopReason::PolicyGated {
            rail: "associate_expansion".to_string(),
            profile: PolicyProfile::Compliant,
            detail: "associate expansion gated under the Compliant profile".to_string(),
        },
        ScanStopReason::SourceUnavailable {
            source: SourceId::new("public_web").unwrap(),
            http_status: Some(503),
            note: "discovery unavailable".to_string(),
        },
        // http_status None serializes as an explicit `null` (no skip) — locked here.
        ScanStopReason::SourceUnavailable {
            source: SourceId::new("public_web").unwrap(),
            http_status: None,
            note: "connector timeout".to_string(),
        },
        ScanStopReason::Error {
            code: "repo_error".to_string(),
        },
    ]
}

/// Every ScanEvent variant, all stop reasons, all routings, all profiles, multibyte text.
fn event_corpus() -> Vec<ScanEvent> {
    let scan = ScanId(uid(1));
    let mut evs = vec![
        ScanEvent::ScanStarted {
            scan_id: scan,
            tenant_id: TenantId(uid(2)),
            name: "अदा 'Ada' Lovelace 👩‍💻".to_string(),
            depth: Depth(2),
            sources: vec![
                SourceId::new("public_web").unwrap(),
                SourceId::new("instagram").unwrap(),
            ],
            profile: PolicyProfile::Dev,
            occurred_at: ts(),
        },
        ScanEvent::NodeExpanded {
            scan_id: scan,
            person_id: PersonId(uid(3)),
            canonical_id: PersonId(uid(3)),
            depth: Depth(0),
            neighbors: vec![
                NeighborRef {
                    person_id: PersonId(uid(4)),
                    canonical_id: PersonId(uid(4)),
                    boundary: false,
                },
                NeighborRef {
                    person_id: PersonId(uid(5)),
                    canonical_id: PersonId(uid(5)),
                    boundary: true,
                },
            ],
            discovered_neighbors: 2,
            budget_spent: 1,
            budget_total: 100,
            occurred_at: ts(),
        },
        ScanEvent::ReportReady {
            scan_id: scan,
            person_id: PersonId(uid(3)),
            report_id: ReportId(uid(6)),
            version: 2,
            occurred_at: ts(),
        },
    ];
    for (i, via) in [
        MergeRouting::AutoMerge,
        MergeRouting::ReviewRequired,
        MergeRouting::NoMerge,
    ]
    .into_iter()
    .enumerate()
    {
        evs.push(ScanEvent::PersonResolved {
            scan_id: scan,
            person_id: PersonId(uid(10 + i as u128)),
            canonical_id: PersonId(uid(3)),
            confidence: Confidence::new(0.5 + 0.1 * i as f64).unwrap(),
            via,
            merged_from: vec![PersonId(uid(20)), PersonId(uid(21))],
            occurred_at: ts(),
        });
    }
    for reason in all_stop_reasons() {
        evs.push(ScanEvent::ScanStopped {
            scan_id: scan,
            reason,
            expanded_count: 7,
            depth_reached: Depth(1),
            occurred_at: ts(),
        });
    }
    // The compliant/prod profile casings.
    for profile in [PolicyProfile::Compliant, PolicyProfile::Prod] {
        evs.push(ScanEvent::ScanStarted {
            scan_id: scan,
            tenant_id: TenantId(uid(2)),
            name: "Ada".to_string(),
            depth: Depth(0),
            sources: vec![SourceId::new("public_web").unwrap()],
            profile,
            occurred_at: ts(),
        });
    }
    evs
}

fn datum(
    id: u128,
    field: Field,
    value: DatumValue,
    provenance: Provenance,
    span: Option<SourceSpan>,
) -> Datum {
    Datum {
        id: DatumId(uid(id)),
        tenant: TenantId(uid(2)),
        subject: SubjectRef::Person(PersonId(uid(3))),
        field,
        value,
        polarity: Polarity::Asserted,
        confidence: Confidence::new(0.9).unwrap(),
        provenance,
        source_span: span,
        valid_time: ValidInterval {
            from: ts(),
            to: None,
        },
    }
}

/// A graph exercising every DatumValue variant, every Relation variant, boundary/report states,
/// full + minimal provenance and a multibyte span quote.
fn graph_corpus() -> application::GraphContract {
    let root = PersonId(uid(3));
    let golden_root = vec![
        GoldenDatum {
            canonical: root,
            datum: datum(
                30,
                Field::Name,
                DatumValue::Text("अदा Lovelace 👩‍💻".to_string()),
                full_provenance(),
                Some(SourceSpan::new(10, 42, "अदा Lovelace 👩‍💻").unwrap()),
            ),
        },
        GoldenDatum {
            canonical: root,
            datum: datum(
                31,
                Field::Employer,
                DatumValue::Normalized {
                    raw: "Analytical Engines Ltd.".to_string(),
                    normalized: "analytical engines".to_string(),
                },
                minimal_provenance(),
                None,
            ),
        },
        GoldenDatum {
            canonical: root,
            datum: datum(
                32,
                Field::Other("press".into()),
                DatumValue::Unavailable(UnavailableReason::RateLimited),
                minimal_provenance(),
                None,
            ),
        },
    ];

    let relations = [
        Relation::Tagged,
        Relation::Mentioned,
        Relation::AppearsWith,
        Relation::Follows,
        Relation::Employs,
        Relation::StudiedWith,
        Relation::SameAs,
        Relation::Other("collaborated_with".into()),
    ];
    let edges: Vec<Edge> = relations
        .into_iter()
        .enumerate()
        .map(|(i, relation)| Edge {
            id: EdgeId(uid(100 + i as u128)),
            tenant: TenantId(uid(2)),
            src: root,
            dst: PersonId(uid(4)),
            relation,
            directed: i % 2 == 0,
            confidence: Confidence::new(0.6).unwrap(),
            provenance: if i % 2 == 0 {
                full_provenance()
            } else {
                minimal_provenance()
            },
            source_span: Some(SourceSpan::new(0, 4, "with").unwrap()),
            valid_time: ValidInterval {
                from: ts(),
                to: None,
            },
        })
        .collect();

    let view = GraphView {
        scan_id: ScanId(uid(1)),
        root,
        stopped: Some(ScanStopReason::DepthReached { depth: Depth(1) }),
        nodes: vec![
            GraphViewNode {
                person_id: root,
                canonical_id: root,
                depth: 0,
                boundary: false,
                display: Some("अदा Lovelace 👩‍💻".to_string()),
                golden: golden_root,
                report: Some(ReportRef {
                    report_id: ReportId(uid(6)),
                    version: 1,
                }),
            },
            GraphViewNode {
                person_id: PersonId(uid(4)),
                canonical_id: PersonId(uid(4)),
                depth: 1,
                boundary: true,
                display: None,
                golden: Vec::new(),
                report: None,
            },
        ],
        edges,
    };
    render_graph_contract(&view)
}

/// domain JSON -> mirror -> JSON must be BYTE-identical (both directions of drift break this).
fn assert_roundtrip<M>(domain_value: &impl serde::Serialize, what: &str)
where
    M: serde::de::DeserializeOwned + serde::Serialize,
{
    let dj = serde_json::to_value(domain_value).expect("domain serializes");
    let mirror: M = serde_json::from_value(dj.clone()).unwrap_or_else(|e| {
        panic!("mirror must accept every domain wire value ({what}): {e}\n{dj:#}")
    });
    let mj = serde_json::to_value(&mirror).expect("mirror serializes");
    assert_eq!(dj, mj, "mirror re-serialization drifted for {what}");
    // Byte-level too (object ordering is BTreeMap-stable in serde_json).
    assert_eq!(
        serde_json::to_string(&dj).unwrap(),
        serde_json::to_string(&mj).unwrap(),
        "byte drift for {what}"
    );
}

#[test]
fn every_scan_event_roundtrips_through_the_mirror() {
    for ev in event_corpus() {
        assert_roundtrip::<wire::ScanEvent>(&ev, ev.kind());
    }
}

#[test]
fn every_stop_reason_roundtrips_through_the_mirror() {
    for reason in all_stop_reasons() {
        assert_roundtrip::<wire::ScanStopReason>(&reason, "ScanStopReason");
    }
}

#[test]
fn the_graph_contract_roundtrips_through_the_mirror() {
    let contract = graph_corpus();
    assert_roundtrip::<wire::GraphContract>(&contract, "GraphContract");
}

/// EVERY variant of every leaf wire enum round-trips — a mirror-side variant rename/serde-rename
/// (e.g. "fixing" the surprising `consented_o_auth` spelling) must fail here, not surface as a
/// P7 Zod rejection at runtime. (The Relation/MergeRouting/PolicyProfile/ScanStopReason unions are
/// already exhaustively covered by the corpus tests above.)
#[test]
fn every_leaf_enum_variant_roundtrips_through_the_mirror() {
    let methods = [
        CaptureMethod::ConsentedOAuth,
        CaptureMethod::PublicWebFetch,
        CaptureMethod::BrowserRender,
        CaptureMethod::LicensedProvider,
        CaptureMethod::Manual,
        CaptureMethod::Derived,
    ];
    for method in methods {
        let prov = Provenance {
            method,
            ..minimal_provenance()
        };
        // Round-trip via a full datum so the field sits in its real wire position.
        let d = datum(
            90,
            Field::Bio,
            DatumValue::Text("x".to_string()),
            prov,
            None,
        );
        let contract = render_graph_contract(&GraphView {
            scan_id: ScanId(uid(1)),
            root: PersonId(uid(3)),
            stopped: None,
            nodes: vec![GraphViewNode {
                person_id: PersonId(uid(3)),
                canonical_id: PersonId(uid(3)),
                depth: 0,
                boundary: false,
                display: None,
                golden: vec![GoldenDatum {
                    canonical: PersonId(uid(3)),
                    datum: d,
                }],
                report: None,
            }],
            edges: Vec::new(),
        });
        assert_roundtrip::<wire::GraphContract>(&contract, &format!("CaptureMethod::{method:?}"));
    }

    let reasons = [
        UnavailableReason::SourceBlocked,
        UnavailableReason::RateLimited,
        UnavailableReason::Timeout,
        UnavailableReason::ContentFilter,
        UnavailableReason::NotFound,
        UnavailableReason::ConsentMissing,
    ];
    for reason in reasons {
        let d = datum(
            91,
            Field::Other("capture".into()),
            DatumValue::Unavailable(reason),
            minimal_provenance(),
            None,
        );
        // DatumContract is the wire position of DatumValue; project it directly.
        let projected = application::contract::graph::project_datums(&[GoldenDatum {
            canonical: PersonId(uid(3)),
            datum: d,
        }]);
        assert_roundtrip::<Vec<wire::DatumContract>>(
            &projected,
            &format!("UnavailableReason::{reason:?}"),
        );
    }
}

#[test]
fn every_scan_event_validates_against_the_served_events_schema() {
    let validator =
        jsonschema::validator_for(&events_schema_json()).expect("events schema compiles");
    for ev in event_corpus() {
        let payload = serde_json::to_value(&ev).unwrap();
        assert!(
            validator.is_valid(&payload),
            "event rejected by its own schema: {payload:#}"
        );
    }
}

#[test]
fn the_graph_contract_validates_against_the_served_graph_schema() {
    let validator = jsonschema::validator_for(&graph_schema_json()).expect("graph schema compiles");
    let payload = serde_json::to_value(graph_corpus()).unwrap();
    assert!(
        validator.is_valid(&payload),
        "graph contract rejected by its own schema: {payload:#}"
    );
}

#[test]
fn the_events_schema_rejects_the_wrong_discriminator_and_casing() {
    let validator =
        jsonschema::validator_for(&events_schema_json()).expect("events schema compiles");

    // `type`-tagged (the wrong discriminator P6 explicitly pinned against).
    let type_tagged = serde_json::json!({
        "type": "ScanStarted", "scan_id": uid(1), "tenant_id": uid(2), "name": "Ada",
        "depth": 0, "sources": ["public_web"], "profile": "dev",
        "occurred_at": "2020-01-01T00:00:00Z"
    });
    assert!(
        !validator.is_valid(&type_tagged),
        "a type-tagged event must be rejected"
    );

    // An unknown kind on an otherwise STRUCTURALLY COMPLETE ScanStarted payload — the rejection is
    // attributable to the `kind` discriminator itself, not to missing required fields.
    let unknown_kind = serde_json::json!({
        "kind": "ScanPaused", "scan_id": uid(1), "tenant_id": uid(2), "name": "Ada",
        "depth": 0, "sources": ["public_web"], "profile": "dev",
        "occurred_at": "2020-01-01T00:00:00Z"
    });
    assert!(
        !validator.is_valid(&unknown_kind),
        "an unknown kind must be rejected even on a structurally complete payload"
    );

    // Wrong enum casing (PascalCase where the wire is snake_case).
    let wrong_via = serde_json::json!({
        "kind": "PersonResolved", "scan_id": uid(1), "person_id": uid(3), "canonical_id": uid(3),
        "confidence": 1.0, "via": "NoMerge", "merged_from": [],
        "occurred_at": "2020-01-01T00:00:00Z"
    });
    assert!(
        !validator.is_valid(&wrong_via),
        "a PascalCase via must be rejected"
    );

    // A terminal without its mandatory reason.
    let missing_reason = serde_json::json!({
        "kind": "ScanStopped", "scan_id": uid(1), "expanded_count": 0, "depth_reached": 0,
        "occurred_at": "2020-01-01T00:00:00Z"
    });
    assert!(
        !validator.is_valid(&missing_reason),
        "a reason-less terminal must be rejected"
    );
}

#[test]
fn events_schema_is_byte_stable() {
    insta::assert_json_snapshot!("events_schema", events_schema_json());
}

#[test]
fn graph_schema_is_byte_stable() {
    insta::assert_json_snapshot!("graph_schema", graph_schema_json());
}
