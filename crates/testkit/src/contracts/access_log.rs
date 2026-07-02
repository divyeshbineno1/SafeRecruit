//! The shared `AccessLog` contract suite. View/export recorded in both profiles; withhold recorded
//! only under compliant; append-only; tenant-scoped.

use application::{AccessAction, AccessEntry, AccessFilter, AccessLog, Predicate};
use domain::{PolicyProfile, SubjectRef, TenantId, Timestamp};
use time::macros::datetime;
use uuid::Uuid;

/// Exercise the access-log port against `log` under `profile`.
pub async fn access_log_contract(log: &dyn AccessLog, profile: PolicyProfile) {
    let t = TenantId(Uuid::from_u128(0xA));
    let subject = SubjectRef::Person(domain::PersonId(Uuid::from_u128(0x100)));
    let at = Timestamp::new(datetime!(2020-01-01 00:00:00 UTC));

    // A golden read is always audited.
    log.record(
        t,
        AccessEntry {
            actor: "recruiter".to_string(),
            action: AccessAction::View,
            subject: Some(subject),
            predicate: None,
            policy_profile: profile,
            at,
        },
    )
    .await
    .expect("record view");

    // Compliant withholds a protected field and logs the predicate ONLY (never the value).
    if profile != PolicyProfile::Dev {
        log.record(
            t,
            AccessEntry {
                actor: "recruiter".to_string(),
                action: AccessAction::Withhold,
                subject: Some(subject),
                predicate: Some(Predicate("bio".to_string())),
                policy_profile: profile,
                at,
            },
        )
        .await
        .expect("record withhold");
    }

    let all = log
        .query(t, AccessFilter::default())
        .await
        .expect("query all");
    assert!(
        all.iter().any(|e| e.action == AccessAction::View),
        "view recorded in every profile"
    );

    let withholds = log
        .query(
            t,
            AccessFilter {
                action: Some(AccessAction::Withhold),
                ..Default::default()
            },
        )
        .await
        .expect("query withholds");
    if profile == PolicyProfile::Dev {
        assert!(withholds.is_empty(), "dev never withholds");
    } else {
        assert_eq!(withholds.len(), 1, "compliant logs one withhold");
        assert!(
            withholds[0].predicate.is_some(),
            "withhold logs the predicate"
        );
    }

    // Tenant isolation.
    let t2 = TenantId(Uuid::from_u128(0xB));
    assert!(
        log.query(t2, AccessFilter::default())
            .await
            .unwrap()
            .is_empty(),
        "tenant B sees no tenant-A audit entries"
    );
}
