//! Value-object coverage: SourceSpan, the id newtypes, the PolicyProfile wire form, and the
//! StoppedReason/ScanOutcome serde round-trip mandated by the spec's things_to_test.

use std::collections::BTreeMap;

use domain::{
    Depth, DomainError, EdgeKey, EdgeRecord, GraphSnapshot, PersonId, PersonNode, PolicyProfile,
    ScanBudget, ScanId, ScanOutcome, SourceSpan, StoppedReason, TenantId,
};
use testkit::{SeqIdGenerator, TestClock, canonical_json};
use time::macros::datetime;
use uuid::Uuid;

#[test]
fn source_span_valid_and_helpers() {
    let s = SourceSpan::new(3, 7, "quot").unwrap();
    assert_eq!(s.start, 3);
    assert_eq!(s.end, 7);
    assert_eq!(s.quote, "quot");
    assert_eq!(s.len(), 4);
    assert!(!s.is_empty());

    let empty = SourceSpan::new(5, 5, "").unwrap();
    assert!(empty.is_empty());
    assert_eq!(empty.len(), 0);
}

#[test]
fn source_span_rejects_inverted() {
    let err = SourceSpan::new(9, 4, "x").unwrap_err();
    assert_eq!(err, DomainError::SpanOutOfOrder { start: 9, end: 4 });
    assert!(err.to_string().contains("source span end"));
}

#[test]
fn source_span_roundtrips_multibyte_quote() {
    // Byte offsets over a Devanagari + emoji quote survive serde round-trip verbatim.
    let quote = "नमस्ते 👋";
    let s = SourceSpan::new(0, quote.len(), quote).unwrap();
    let json = serde_json::to_string(&s).unwrap();
    let back: SourceSpan = serde_json::from_str(&json).unwrap();
    assert_eq!(s, back);
    assert_eq!(back.quote, quote);
    assert_eq!(back.len(), quote.len());
}

#[test]
fn policy_profile_serializes_lowercase() {
    assert_eq!(
        serde_json::to_string(&PolicyProfile::Dev).unwrap(),
        "\"dev\""
    );
    assert_eq!(
        serde_json::to_string(&PolicyProfile::Compliant).unwrap(),
        "\"compliant\""
    );
    assert_eq!(
        serde_json::to_string(&PolicyProfile::Prod).unwrap(),
        "\"prod\""
    );
    for p in [
        PolicyProfile::Dev,
        PolicyProfile::Compliant,
        PolicyProfile::Prod,
    ] {
        let j = serde_json::to_string(&p).unwrap();
        let back: PolicyProfile = serde_json::from_str(&j).unwrap();
        assert_eq!(p, back);
    }
}

#[test]
fn stopped_reason_variants_roundtrip() {
    // The three DOMAIN early-stop tags (now field-carrying). P6 maps AssociateExpansionGated ->
    // wire PolicyGated; the domain enum keeps these exact spellings + fields.
    let cases = [
        StoppedReason::BudgetExhausted {
            budget: ScanBudget(10),
            expanded: 3,
        },
        StoppedReason::DepthReached {
            max_depth: Depth(2),
        },
        StoppedReason::AssociateExpansionGated {
            profile: PolicyProfile::Compliant,
        },
    ];
    for reason in cases {
        let j = serde_json::to_string(&reason).unwrap();
        let back: StoppedReason = serde_json::from_str(&j).unwrap();
        assert_eq!(reason, back);
    }
    // The gated profile renders lowercase (matches POLICY_PROFILE + the P6 wire `profile`).
    let gated = StoppedReason::AssociateExpansionGated {
        profile: PolicyProfile::Compliant,
    };
    assert!(
        serde_json::to_string(&gated)
            .unwrap()
            .contains("\"compliant\"")
    );
}

#[test]
fn scan_outcome_distinguishes_drain_from_early_stop() {
    let completed = ScanOutcome::Completed;
    let stopped = ScanOutcome::Stopped(StoppedReason::DepthReached {
        max_depth: Depth(1),
    });
    assert_ne!(completed, stopped);
    for oc in [completed, stopped] {
        let j = serde_json::to_string(&oc).unwrap();
        let back: ScanOutcome = serde_json::from_str(&j).unwrap();
        assert_eq!(oc, back);
    }
}

#[test]
fn id_newtypes_are_ordered_and_serde_stable() {
    let a = PersonId(Uuid::from_u128(1));
    let b = PersonId(Uuid::from_u128(2));
    assert!(a < b, "Ord => valid BTreeMap key");

    let j = serde_json::to_string(&a).unwrap();
    let back: PersonId = serde_json::from_str(&j).unwrap();
    assert_eq!(a, back);

    // TenantId + ScanId exist as distinct newtypes (present from commit #1).
    let t = TenantId(Uuid::from_u128(3));
    let s = ScanId(Uuid::from_u128(4));
    assert_eq!(
        serde_json::from_str::<TenantId>(&serde_json::to_string(&t).unwrap()).unwrap(),
        t
    );
    assert_eq!(
        serde_json::from_str::<ScanId>(&serde_json::to_string(&s).unwrap()).unwrap(),
        s
    );

    let mut m: BTreeMap<PersonId, u8> = BTreeMap::new();
    m.insert(b, 1);
    m.insert(a, 0);
    assert_eq!(m.keys().next(), Some(&a), "BTreeMap iterates in id order");
}

#[test]
fn graph_snapshot_with_person_nodes_serializes_deterministically() {
    let clock = TestClock::fixed(datetime!(2020-01-01 00:00:00 UTC));
    let ids = SeqIdGenerator::starting_at(1_577_836_800_000, 0);
    let mut snap = GraphSnapshot::empty(&clock, &ids);
    snap.persons
        .insert(PersonId(Uuid::from_u128(1)), PersonNode::default());
    snap.persons
        .insert(PersonId(Uuid::from_u128(2)), PersonNode::default());

    // Exercises the PersonId-as-JSON-map-key path (P1 relies on this) + BTreeMap determinism.
    assert_eq!(canonical_json(&snap), canonical_json(&snap));
    let v: serde_json::Value = serde_json::from_slice(&canonical_json(&snap)).unwrap();
    assert_eq!(v["persons"].as_object().unwrap().len(), 2);
    assert!(v["edges"].as_object().unwrap().is_empty());
}

#[test]
fn edge_value_objects_serialize() {
    // Edges stay empty in the P0 snapshot map, but the value objects must serialize as VALUES
    // (exercises their derives without the struct-as-map-key limitation).
    let key = EdgeKey {
        from: PersonId(Uuid::from_u128(1)),
        to: PersonId(Uuid::from_u128(2)),
        kind: "tagged".to_string(),
    };
    let key_json = serde_json::to_value(&key).unwrap();
    assert_eq!(key_json["kind"], "tagged");
    assert!(serde_json::to_value(EdgeRecord::default()).is_ok());
    assert!(serde_json::to_value(PersonNode::default()).is_ok());

    // EdgeKey is Ord (deterministic edge ordering downstream).
    let key2 = EdgeKey {
        kind: "mentioned".to_string(),
        ..key.clone()
    };
    assert!(key2 < key, "'mentioned' < 'tagged' by kind");
}
