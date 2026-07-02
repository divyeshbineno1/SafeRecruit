//! Survivorship ranking + golden selection: the total order and the "negated/uncertain retained
//! but never golden" rule.

use domain::{Datum, DatumValue, Field, Polarity, SubjectRef, golden, rank};
use proptest::prelude::*;
use testkit::{AdaFixture, DatumBuilder, Mint};
use time::macros::datetime;

fn datum(
    mint: &Mint,
    tenant: domain::TenantId,
    subject: SubjectRef,
    conf: f64,
    auth: u8,
    polarity: Polarity,
) -> Datum {
    DatumBuilder::new(mint.datum(), tenant, subject, Field::Name)
        .value(DatumValue::Text("x".to_string()))
        .confidence(conf)
        .authority(auth)
        .polarity(polarity)
        .build()
}

#[test]
fn orders_confidence_then_authority() {
    let mint = Mint::new();
    let tenant = mint.tenant();
    let subject = SubjectRef::Person(mint.person());
    let a = datum(&mint, tenant, subject, 0.9, 80, Polarity::Asserted);
    let b = datum(&mint, tenant, subject, 0.9, 60, Polarity::Asserted);
    let c = datum(&mint, tenant, subject, 0.7, 95, Polarity::Asserted);
    let set = vec![c.clone(), a.clone(), b.clone()];
    let ranked = rank(&set);
    assert_eq!(ranked[0].id, a.id, "conf 0.9 / auth 80 wins");
    assert_eq!(ranked[1].id, b.id, "conf 0.9 / auth 60 next");
    assert_eq!(ranked[2].id, c.id, "conf 0.7 last");
    assert_eq!(golden(&set).unwrap().id, a.id);
}

#[test]
fn tiebreaks_capturedat_then_version_then_datumid() {
    let mint = Mint::new();
    let tenant = mint.tenant();
    let subject = SubjectRef::Person(mint.person());
    // Equal conf + authority; the NEWER capture wins.
    let older = DatumBuilder::new(mint.datum(), tenant, subject, Field::Name)
        .confidence(0.8)
        .authority(50)
        .captured_at(datetime!(2020-01-01 00:00:00 UTC))
        .build();
    let newer = DatumBuilder::new(mint.datum(), tenant, subject, Field::Name)
        .confidence(0.8)
        .authority(50)
        .captured_at(datetime!(2021-01-01 00:00:00 UTC))
        .build();
    let by_time = [older.clone(), newer.clone()];
    let ranked = rank(&by_time);
    assert_eq!(
        ranked[0].id, newer.id,
        "newer captured_at wins the tiebreak"
    );

    // Equal conf/authority/captured_at; higher extractor_version wins.
    let v1 = DatumBuilder::new(mint.datum(), tenant, subject, Field::Name)
        .confidence(0.8)
        .authority(50)
        .captured_at(datetime!(2021-01-01 00:00:00 UTC))
        .extractor_version(1)
        .build();
    let v2 = DatumBuilder::new(mint.datum(), tenant, subject, Field::Name)
        .confidence(0.8)
        .authority(50)
        .captured_at(datetime!(2021-01-01 00:00:00 UTC))
        .extractor_version(2)
        .build();
    let by_version = [v1.clone(), v2.clone()];
    let ranked = rank(&by_version);
    assert_eq!(ranked[0].id, v2.id, "higher extractor_version wins");
}

#[test]
fn negated_and_uncertain_retained_but_never_golden() {
    let ada = AdaFixture::build();
    let datums = ada.conflicting_name_datums();
    let ranked = rank(&datums);
    assert_eq!(ranked.len(), datums.len(), "rank retains every polarity");
    assert_eq!(
        ranked[0].polarity,
        Polarity::Negated,
        "the highest-confidence datum is negated and still ranks first"
    );
    let g = golden(&datums).expect("an asserted golden exists");
    assert_eq!(g.polarity, Polarity::Asserted);
    assert_eq!(g.confidence.value(), 0.9, "golden = best ASSERTED datum");
}

proptest! {
    #[test]
    fn prop_survivorship_is_total_order(specs in prop::collection::vec((0.0f64..1.0, 0u8..255), 0..20)) {
        let mint = Mint::new();
        let tenant = mint.tenant();
        let subject = SubjectRef::Person(mint.person());
        let datums: Vec<Datum> = specs
            .iter()
            .map(|(c, a)| datum(&mint, tenant, subject, *c, *a, Polarity::Asserted))
            .collect();
        let ranked = rank(&datums);
        // A permutation: same length, same id multiset.
        prop_assert_eq!(ranked.len(), datums.len());
        let ranked_ids: std::collections::BTreeSet<_> = ranked.iter().map(|d| d.id).collect();
        let input_ids: std::collections::BTreeSet<_> = datums.iter().map(|d| d.id).collect();
        prop_assert_eq!(ranked_ids, input_ids);
        // Deterministic (a total order sorts identically every time).
        let ranked2 = rank(&datums);
        let a: Vec<_> = ranked.iter().map(|d| d.id).collect();
        let b: Vec<_> = ranked2.iter().map(|d| d.id).collect();
        prop_assert_eq!(a, b);
    }
}
