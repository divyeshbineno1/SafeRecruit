//! The shared `ReportRepo` contract suite — run against BOTH the in-memory reference store AND the
//! Postgres adapter (P6-B). Covers: absence (latest None / exists false — never a phantom row),
//! append-only versioning (latest = max version), rendered_json round-trip, and cross-tenant
//! isolation.

use application::{ReportRepo, ReportVersion};
use domain::{PersonId, ReportId, ScanId, TenantId, Timestamp};
use serde_json::json;
use time::macros::datetime;
use uuid::Uuid;

fn ts() -> Timestamp {
    Timestamp::new(datetime!(2020-01-01 00:00:00 UTC))
}

fn version(
    report_id: u128,
    tenant: TenantId,
    scan: ScanId,
    person: PersonId,
    v: u32,
) -> ReportVersion {
    ReportVersion {
        report_id: ReportId(Uuid::from_u128(report_id)),
        tenant,
        scan_id: scan,
        person_id: person,
        version: v,
        rendered_json: json!({ "version": v, "person": person.0.to_string() }),
        created_at: ts(),
    }
}

/// Exercise the full `ReportRepo` surface against `repo`.
pub async fn report_repo_contract(repo: &dyn ReportRepo) {
    let t = TenantId(Uuid::from_u128(0xA));
    let other = TenantId(Uuid::from_u128(0xB));
    let scan = ScanId(Uuid::from_u128(1));
    let person = PersonId(Uuid::from_u128(2));

    // --- absence != a phantom row ---
    assert!(
        repo.latest(t, scan, person)
            .await
            .expect("latest")
            .is_none(),
        "no report yet -> latest None"
    );
    assert!(
        !repo.exists(t, scan, person).await.expect("exists"),
        "no report yet -> exists false (no green ring)"
    );

    // --- put v1: exists true, latest == v1, rendered_json round-trips ---
    let v1 = version(0x10, t, scan, person, 1);
    repo.put(&v1).await.expect("put v1");
    assert!(repo.exists(t, scan, person).await.expect("exists"));
    let got = repo
        .latest(t, scan, person)
        .await
        .expect("latest")
        .expect("v1");
    assert_eq!(got.version, 1);
    assert_eq!(got.report_id, v1.report_id);
    assert_eq!(
        got.rendered_json, v1.rendered_json,
        "rendered_json round-trips via jsonb"
    );

    // --- append-only: put v2 -> latest is v2 (max version wins) ---
    let v2 = version(0x11, t, scan, person, 2);
    repo.put(&v2).await.expect("put v2");
    let got = repo
        .latest(t, scan, person)
        .await
        .expect("latest")
        .expect("v2");
    assert_eq!(got.version, 2, "latest = max version");
    assert_eq!(got.report_id, v2.report_id);

    // --- cross-tenant isolation ---
    assert!(
        repo.latest(other, scan, person)
            .await
            .expect("latest other")
            .is_none(),
        "tenant B sees no tenant-A report"
    );
    assert!(
        !repo
            .exists(other, scan, person)
            .await
            .expect("exists other")
    );
}
