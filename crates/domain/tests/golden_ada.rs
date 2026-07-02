//! Golden snapshots: the same Ada fixture produces an expanded associate graph under a Dev
//! (allowed) policy and an explicit AssociateExpansionGated stop under a Compliant (gated) policy;
//! plus survivorship + identity-routing goldens. Locked in CI under INSTA_UPDATE=no.

use std::collections::BTreeSet;

use domain::{
    Confidence, ExpansionMode, FellegiSunterScorer, IdentityFeatures, MergeRouting,
    MergeThresholds, PolicyProfile, ScanOutcome, StaticExpansionPolicy, StoppedReason, golden,
    rank, route,
};
use testkit::AdaFixture;

fn allowed() -> StaticExpansionPolicy {
    StaticExpansionPolicy(ExpansionMode::Allowed)
}
fn gated() -> StaticExpansionPolicy {
    StaticExpansionPolicy(ExpansionMode::Gated {
        profile: PolicyProfile::Compliant,
    })
}

#[test]
fn ada_frontier_dev() {
    let result = AdaFixture::build().run_scan(1, 500, &allowed());
    assert_eq!(result.outcome, ScanOutcome::Completed);
    assert_eq!(
        result.expanded.len(),
        5,
        "candidate + 4 associates expanded"
    );
    assert!(result.boundary.is_empty());
    insta::assert_json_snapshot!("ada_frontier__dev", result);
}

#[test]
fn ada_frontier_compliant() {
    let result = AdaFixture::build().run_scan(1, 500, &gated());
    assert!(matches!(
        result.outcome,
        ScanOutcome::Stopped(StoppedReason::AssociateExpansionGated { .. })
    ));
    assert_eq!(result.expanded.len(), 1, "candidate only");
    assert_eq!(result.boundary.len(), 4, "associates drawn as boundary");
    insta::assert_json_snapshot!("ada_frontier__compliant", result);
}

#[test]
fn dev_minus_compliant_is_the_associate_subtree() {
    let ada = AdaFixture::build();
    let dev = ada.run_scan(1, 500, &allowed());
    let comp = ada.run_scan(1, 500, &gated());
    let dev_set: BTreeSet<_> = dev.expanded.iter().collect();
    let comp_set: BTreeSet<_> = comp.expanded.iter().collect();
    let diff: BTreeSet<_> = dev_set.difference(&comp_set).collect();
    assert_eq!(
        diff.len(),
        4,
        "the kill-switch is one profile value: the diff is exactly the 4 associates"
    );
}

#[test]
fn ada_survivorship() {
    let ada = AdaFixture::build();
    let datums = ada.conflicting_name_datums();
    let ranked: Vec<_> = rank(&datums)
        .iter()
        .map(|d| {
            serde_json::json!({
                "value": format!("{:?}", d.value),
                "polarity": format!("{:?}", d.polarity),
                "confidence": d.confidence.value(),
                "authority": d.provenance.source_authority.0,
            })
        })
        .collect();
    let golden_value = golden(&datums).map(|d| format!("{:?}", d.value));
    insta::assert_json_snapshot!(
        "ada_survivorship",
        serde_json::json!({ "ranked": ranked, "golden": golden_value })
    );
}

#[test]
fn ada_identity_routing() {
    let scorer = FellegiSunterScorer::default();
    let thresholds = MergeThresholds::new(Confidence::clamp(0.5), Confidence::clamp(0.9));

    let feat = |build: fn(&mut IdentityFeatures)| {
        let mut f = IdentityFeatures::default();
        build(&mut f);
        f
    };

    // Exact-key pair -> AutoMerge.
    let exact_a = feat(|f| f.email = Some("ada@x.test".to_string()));
    let exact_b = feat(|f| f.email = Some("ada@x.test".to_string()));
    // Ambiguous (distinctive name, low frequency) -> ReviewRequired.
    let amb_a = feat(|f| {
        f.name = Some("Ada Lovelace".to_string());
        f.name_frequency = 0.1;
    });
    let amb_b = amb_a.clone();
    // Common name only -> NoMerge.
    let name_a = feat(|f| {
        f.name = Some("John Smith".to_string());
        f.name_frequency = 0.98;
    });
    let name_b = name_a.clone();

    let decisions = serde_json::json!({
        "exact_key": format!("{:?}", route(&exact_a, &exact_b, &scorer, &thresholds)),
        "ambiguous": format!("{:?}", route(&amb_a, &amb_b, &scorer, &thresholds)),
        "name_only": format!("{:?}", route(&name_a, &name_b, &scorer, &thresholds)),
    });

    // Invariants alongside the snapshot.
    assert_eq!(
        route(&exact_a, &exact_b, &scorer, &thresholds),
        MergeRouting::AutoMerge
    );
    assert_ne!(
        route(&name_a, &name_b, &scorer, &thresholds),
        MergeRouting::AutoMerge
    );

    insta::assert_json_snapshot!("ada_identity_routing", decisions);
}
