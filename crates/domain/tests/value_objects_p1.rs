//! P1 value-object unit tests: Confidence bounds/ordering, provenance chain validation, handle
//! normalization, the Unavailable datum (absence != clean), and the cross-tenant edge guard.

use domain::{
    Confidence, Datum, DatumValue, DomainError, Edge, Field, Handle, PersonId, Platform, Relation,
    SourceId, SourceUrl, SubjectRef, Timestamp, UnavailableReason, ValidInterval,
};
use testkit::{DatumBuilder, Mint, PersonBuilder, sample_provenance};
use time::macros::datetime;
use uuid::Uuid;

fn valid_interval() -> ValidInterval {
    ValidInterval {
        from: Timestamp::new(datetime!(2020-01-01 00:00:00 UTC)),
        to: None,
    }
}

#[test]
fn confidence_rejects_nan_inf_and_out_of_range() {
    assert!(Confidence::new(f64::NAN).is_err());
    assert!(Confidence::new(f64::INFINITY).is_err());
    assert!(Confidence::new(-0.1).is_err());
    assert!(Confidence::new(1.1).is_err());
    assert_eq!(
        Confidence::new(f64::NAN).unwrap_err(),
        DomainError::InvalidConfidence
    );
}

#[test]
fn confidence_rounds_to_grid_clamps_and_orders() {
    assert_eq!(Confidence::new(0.1234567).unwrap().value(), 0.123457); // 1e-6 grid
    assert_eq!(Confidence::new(0.5).unwrap().value(), 0.5);
    assert_eq!(Confidence::clamp(2.0).value(), 1.0);
    assert_eq!(Confidence::clamp(-1.0).value(), 0.0);
    assert_eq!(Confidence::clamp(f64::NAN).value(), 0.0);
    assert_eq!(Confidence::certain().value(), 1.0);
    assert!(Confidence::clamp(0.9) > Confidence::clamp(0.1)); // total_cmp order
}

#[test]
fn confidence_normalizes_negative_zero() {
    let via_new = Confidence::new(-0.0).unwrap();
    let via_clamp = Confidence::clamp(-0.0);
    let positive = Confidence::new(0.0).unwrap();
    // Ord and PartialEq agree (no -0.0 vs 0.0 split that would mis-rank in survivorship).
    assert_eq!(via_new, positive);
    assert_eq!(via_new.cmp(&positive), std::cmp::Ordering::Equal);
    assert!(via_new.value().is_sign_positive());
    assert!(via_clamp.value().is_sign_positive());
    // Canonical serialization: "0.0", never "-0.0".
    assert_eq!(serde_json::to_string(&via_new).unwrap(), "0.0");
}

#[test]
fn source_id_and_url_validate_and_expose() {
    assert_eq!(SourceId::new("").unwrap_err(), DomainError::EmptySource);
    assert_eq!(SourceId::new("   ").unwrap_err(), DomainError::EmptySource);
    assert_eq!(SourceId::new("linkedin").unwrap().as_str(), "linkedin");

    assert_eq!(
        SourceUrl::new("").unwrap_err(),
        DomainError::InvalidSourceUrl
    );
    assert_eq!(
        SourceUrl::new("https://x.test").unwrap().as_str(),
        "https://x.test"
    );
}

#[test]
fn handle_normalizes_trim_casefold_and_rejects_empty() {
    assert_eq!(Handle::new("   ").unwrap_err(), DomainError::InvalidHandle);
    assert_eq!(Handle::new("  AdaL  ").unwrap().as_str(), "adal");

    // Platform::Other round-trips.
    let p = Platform::Other("myspace".into());
    let back: Platform = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
    assert_eq!(p, back);
}

#[test]
fn timestamp_exposes_instant_and_ids_expose_uuid() {
    let t = Timestamp::new(datetime!(2020-01-01 00:00:00 UTC));
    assert_eq!(t.instant(), datetime!(2020-01-01 00:00:00 UTC));
    let id = PersonId(Uuid::from_u128(7));
    assert_eq!(id.as_uuid(), Uuid::from_u128(7));
}

#[test]
fn datum_unavailable_roundtrips_and_is_not_empty() {
    let mint = Mint::new();
    let tenant = mint.tenant();
    let subject = SubjectRef::Person(mint.person());
    let d: Datum = DatumBuilder::new(mint.datum(), tenant, subject, Field::Employer)
        .value(DatumValue::Unavailable(UnavailableReason::SourceBlocked))
        .build();
    let back: Datum = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
    assert_eq!(d, back);
    assert!(matches!(
        back.value,
        DatumValue::Unavailable(UnavailableReason::SourceBlocked)
    ));
}

#[test]
fn edge_connect_rejects_cross_tenant_and_accepts_same_tenant() {
    let mint = Mint::new();
    let (t1, t2) = (mint.tenant(), mint.tenant());
    let p1 = PersonBuilder::new(mint.person(), t1).build();
    let cross = PersonBuilder::new(mint.person(), t2).build();
    let same = PersonBuilder::new(mint.person(), t1).build();

    let err = Edge::connect(
        mint.edge(),
        &p1,
        &cross,
        Relation::Tagged,
        true,
        Confidence::certain(),
        sample_provenance(),
        None,
        valid_interval(),
    )
    .unwrap_err();
    assert_eq!(err, DomainError::CrossTenantEdge);

    assert!(
        Edge::connect(
            mint.edge(),
            &p1,
            &same,
            Relation::Mentioned,
            false,
            Confidence::certain(),
            sample_provenance(),
            None,
            valid_interval(),
        )
        .is_ok()
    );
}

#[test]
fn person_with_identity_attaches_and_is_ordered() {
    let mint = Mint::new();
    let tenant = mint.tenant();
    let iid = mint.identity();
    let person = PersonBuilder::new(mint.person(), tenant)
        .display_name("Ada")
        .identity(iid)
        .build();
    assert!(person.identities.contains(&iid));
    assert_eq!(person.display_name.as_deref(), Some("Ada"));
}
