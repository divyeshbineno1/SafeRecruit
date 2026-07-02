//! The shared `ScanRepo` contract suite — run against BOTH the in-memory reference store AND the
//! Postgres adapter (P6-B) so the two are proven interchangeable. Store semantics are
//! profile-invariant. Covers: the two-phase running->stopped lifecycle, jsonb ScanStopReason
//! round-trip, cross-tenant 404-by-None, newest-first keyset paging (incl. an unknown cursor ->
//! explicit empty page, never a silent wrap), and set_stopped-on-missing -> NotFound.

use application::{ListScansQuery, RepoError, ScanRecord, ScanRepo, ScanStatus};
use domain::{Depth, PersonId, ScanId, ScanStopReason, SourceId, TenantId, Timestamp};
use time::macros::datetime;
use uuid::Uuid;

fn tenant(n: u128) -> TenantId {
    TenantId(Uuid::from_u128(n))
}

fn scan(n: u128) -> ScanId {
    ScanId(Uuid::from_u128(n))
}

fn record(id: ScanId, t: TenantId, day: u8) -> ScanRecord {
    // Distinct created_at per `day` so newest-first ordering is by created_at (id is the tiebreak).
    let created = Timestamp::new(match day {
        1 => datetime!(2020-01-01 00:00:00 UTC),
        2 => datetime!(2020-01-02 00:00:00 UTC),
        _ => datetime!(2020-01-03 00:00:00 UTC),
    });
    ScanRecord {
        id,
        tenant: t,
        name: "Ada Lovelace".to_string(),
        root: PersonId(Uuid::from_u128(id.0.as_u128() ^ 0xF00D)),
        depth: Depth(1),
        sources: vec![SourceId::new("public_web").expect("source")],
        status: ScanStatus::Running,
        stopped_reason: None,
        snapshot_at_seq: 0,
        created_at: created,
    }
}

fn ids(rows: &[ScanRecord]) -> Vec<ScanId> {
    rows.iter().map(|r| r.id).collect()
}

/// Exercise the full `ScanRepo` surface against `repo`.
pub async fn scan_repo_contract(repo: &dyn ScanRepo) {
    let t = tenant(0xA);
    let other = tenant(0xB);
    let (s1, s2, s3) = (scan(1), scan(2), scan(3));

    // --- insert_running + get round-trip (all columns, incl. sources[]/depth) ---
    repo.insert_running(&record(s1, t, 1))
        .await
        .expect("insert s1");
    let got = repo.get(t, s1).await.expect("get").expect("s1 exists");
    assert_eq!(got.status, ScanStatus::Running);
    assert_eq!(got.name, "Ada Lovelace");
    assert_eq!(got.root, record(s1, t, 1).root, "root person round-trips");
    assert_eq!(got.depth, Depth(1));
    assert_eq!(got.sources, vec![SourceId::new("public_web").unwrap()]);
    assert!(got.stopped_reason.is_none(), "running -> no reason");
    assert_eq!(got.snapshot_at_seq, 0);

    // --- cross-tenant get -> None (404-by-existence, never a leak) ---
    assert!(
        repo.get(other, s1).await.expect("get other").is_none(),
        "tenant B cannot see tenant A's scan"
    );

    // --- set_stopped: status + jsonb ScanStopReason + snapshot watermark round-trip ---
    let reason = ScanStopReason::PolicyGated {
        rail: "associate_expansion".to_string(),
        profile: domain::PolicyProfile::Compliant,
        detail: "gated".to_string(),
    };
    repo.set_stopped(t, s1, &reason, 42).await.expect("stop s1");
    let got = repo.get(t, s1).await.expect("get").expect("s1");
    assert_eq!(got.status, ScanStatus::Stopped);
    assert_eq!(
        got.stopped_reason,
        Some(reason),
        "ScanStopReason round-trips via jsonb"
    );
    assert_eq!(got.snapshot_at_seq, 42, "watermark persisted");

    // --- set_stopped on a missing scan -> explicit NotFound (never a silent no-op) ---
    assert_eq!(
        repo.set_stopped(t, scan(0x999), &ScanStopReason::Completed, 1)
            .await,
        Err(RepoError::NotFound)
    );

    // --- ping is a cheap tenant-scoped liveness probe ---
    repo.ping(t).await.expect("ping");

    // --- list: newest-first + keyset paging ---
    repo.insert_running(&record(s2, t, 2))
        .await
        .expect("insert s2");
    repo.insert_running(&record(s3, t, 3))
        .await
        .expect("insert s3");

    let all = repo
        .list(
            t,
            ListScansQuery {
                before: None,
                limit: 10,
            },
        )
        .await
        .expect("list");
    assert_eq!(ids(&all), vec![s3, s2, s1], "newest-first by created_at");

    let page = repo
        .list(
            t,
            ListScansQuery {
                before: None,
                limit: 2,
            },
        )
        .await
        .expect("list page");
    assert_eq!(ids(&page), vec![s3, s2], "limit honoured");

    let older = repo
        .list(
            t,
            ListScansQuery {
                before: Some(s3),
                limit: 10,
            },
        )
        .await
        .expect("list before s3");
    assert_eq!(
        ids(&older),
        vec![s2, s1],
        "cursor returns strictly-older rows"
    );

    let unknown = repo
        .list(
            t,
            ListScansQuery {
                before: Some(scan(0x777)),
                limit: 10,
            },
        )
        .await
        .expect("list unknown cursor");
    assert!(
        unknown.is_empty(),
        "an unknown cursor is an explicit empty page, not a silent wrap to the newest page"
    );

    // --- list id-tiebreak: two scans at the SAME created_at (the real-scan case under a fixed Clock,
    //     and the sub-microsecond case after Timestamp truncation) order by id DESC IDENTICALLY in the
    //     fake and Postgres — no divergence, and keyset paging respects the tiebreak. ---
    let tie = tenant(0xC);
    let (lo, hi) = (scan(0x100), scan(0x200)); // hi > lo
    repo.insert_running(&record(lo, tie, 1))
        .await
        .expect("insert lo");
    repo.insert_running(&record(hi, tie, 1)) // SAME created_at (day 1) as lo
        .await
        .expect("insert hi");
    let tied = repo
        .list(
            tie,
            ListScansQuery {
                before: None,
                limit: 10,
            },
        )
        .await
        .expect("list tie");
    assert_eq!(
        ids(&tied),
        vec![hi, lo],
        "equal created_at -> deterministic id-DESC tiebreak (fake and Postgres agree)"
    );
    let after_hi = repo
        .list(
            tie,
            ListScansQuery {
                before: Some(hi),
                limit: 10,
            },
        )
        .await
        .expect("list before hi");
    assert_eq!(
        ids(&after_hi),
        vec![lo],
        "keyset paging respects the id tiebreak when created_at is equal"
    );

    // --- list is tenant-scoped ---
    assert!(
        repo.list(other, ListScansQuery::default())
            .await
            .expect("list other")
            .is_empty(),
        "tenant B sees none of tenant A's scans"
    );
}
