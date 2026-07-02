//! The shared `PersonGraphRepo` contract suite. Run against BOTH the in-memory reference store AND
//! the Postgres adapter (slice B) so the two are proven interchangeable. Store semantics are
//! profile-invariant (recording seams always on), so the same suite passes under dev and compliant.

use application::PersonGraphRepo;
use domain::{
    Confidence, DatumId, DatumValue, DecidingFeatures, Depth, Edge, EdgeId, Field, PersonId,
    Relation, SubjectRef, TenantId, Timestamp, UnavailableReason, ValidInterval,
};
use time::macros::datetime;
use uuid::Uuid;

use crate::builders::{DatumBuilder, PersonBuilder, sample_provenance};

fn pid(n: u128) -> PersonId {
    PersonId(Uuid::from_u128(n))
}
fn valid() -> ValidInterval {
    ValidInterval {
        from: Timestamp::new(datetime!(2020-01-01 00:00:00 UTC)),
        to: None,
    }
}
fn edge_fn(
    id: u128,
    t: TenantId,
    src: PersonId,
    dst: PersonId,
    relation: Relation,
    directed: bool,
) -> Edge {
    let sp = PersonBuilder::new(src, t).build();
    let dp = PersonBuilder::new(dst, t).build();
    Edge::connect(
        EdgeId(Uuid::from_u128(id)),
        &sp,
        &dp,
        relation,
        directed,
        Confidence::certain(),
        sample_provenance(),
        None,
        valid(),
    )
    .expect("edge")
}
async fn has_neighbor(
    repo: &dyn PersonGraphRepo,
    t: TenantId,
    of: PersonId,
    target: PersonId,
) -> bool {
    repo.neighbors(t, of, Depth(1))
        .await
        .unwrap()
        .nodes
        .iter()
        .any(|n| n.person == target)
}

/// Exercise the full port surface against `repo`.
pub async fn person_graph_contract(repo: &dyn PersonGraphRepo) {
    let t = TenantId(Uuid::from_u128(0xA));
    let ada = pid(0x100);

    // --- survivorship: high-authority employer wins over low-authority (same confidence) ---
    let low = DatumBuilder::new(
        DatumId(Uuid::from_u128(1)),
        t,
        SubjectRef::Person(ada),
        Field::Employer,
    )
    .value(DatumValue::Text("Low Co".to_string()))
    .authority(20)
    .confidence(0.9)
    .build();
    let high = DatumBuilder::new(
        DatumId(Uuid::from_u128(2)),
        t,
        SubjectRef::Person(ada),
        Field::Employer,
    )
    .value(DatumValue::Text("High Co".to_string()))
    .authority(90)
    .confidence(0.9)
    .build();
    let aid = repo.upsert_datum(t, &low).await.expect("upsert low");
    assert_eq!(aid.0, low.id.0, "initial belief assertion_id == DatumId");
    repo.upsert_datum(t, &high).await.expect("upsert high");
    let g = repo
        .golden(t, SubjectRef::Person(ada))
        .await
        .expect("golden");
    let employer = g
        .iter()
        .find(|gd| gd.datum.field == Field::Employer)
        .expect("employer golden");
    assert_eq!(
        employer.datum.value,
        DatumValue::Text("High Co".to_string()),
        "high-authority survivorship winner"
    );

    // --- provenance.confidence round-trips INDEPENDENTLY of the datum confidence ---
    let mut split = DatumBuilder::new(
        DatumId(Uuid::from_u128(6)),
        t,
        SubjectRef::Person(ada),
        Field::Title,
    )
    .value(DatumValue::Text("Countess".to_string()))
    .confidence(0.8)
    .build();
    split.provenance.confidence = Confidence::clamp(0.3); // diverge from datum.confidence (0.8)
    repo.upsert_datum(t, &split)
        .await
        .expect("upsert split-confidence datum");
    let g = repo
        .golden(t, SubjectRef::Person(ada))
        .await
        .expect("golden split");
    let title = g
        .iter()
        .find(|gd| gd.datum.field == Field::Title)
        .expect("title golden");
    assert_eq!(
        title.datum.confidence.value(),
        0.8,
        "datum confidence round-trips"
    );
    assert_eq!(
        title.datum.provenance.confidence.value(),
        0.3,
        "provenance confidence round-trips independently (not collapsed to the datum confidence)"
    );

    // --- absence != clean, BOTH directions of the strict-below rule ---
    // (a) A field with ONLY an unavailable datum -> unavailable becomes golden.
    let loc_un = DatumBuilder::new(
        DatumId(Uuid::from_u128(3)),
        t,
        SubjectRef::Person(ada),
        Field::Location,
    )
    .value(DatumValue::Unavailable(UnavailableReason::SourceBlocked))
    .build();
    repo.upsert_datum(t, &loc_un)
        .await
        .expect("upsert location unavailable");
    // (b) Bio: an unavailable (HIGH authority) then a real (LOW authority) -> the REAL value wins,
    //     proving unavailable ranks strictly below every real asserted value regardless of authority.
    let bio_un = DatumBuilder::new(
        DatumId(Uuid::from_u128(4)),
        t,
        SubjectRef::Person(ada),
        Field::Bio,
    )
    .value(DatumValue::Unavailable(UnavailableReason::RateLimited))
    .authority(99)
    .confidence(1.0)
    .build();
    let bio_real = DatumBuilder::new(
        DatumId(Uuid::from_u128(5)),
        t,
        SubjectRef::Person(ada),
        Field::Bio,
    )
    .value(DatumValue::Text("mathematician".to_string()))
    .authority(10)
    .confidence(0.5)
    .build();
    repo.upsert_datum(t, &bio_un)
        .await
        .expect("upsert bio unavailable");
    repo.upsert_datum(t, &bio_real)
        .await
        .expect("upsert bio real");

    let g = repo
        .golden(t, SubjectRef::Person(ada))
        .await
        .expect("golden2");
    let location = g
        .iter()
        .find(|gd| gd.datum.field == Field::Location)
        .expect("location golden");
    assert!(
        matches!(location.datum.value, DatumValue::Unavailable(_)),
        "unavailable is golden when no real value exists (distinct from absence)"
    );
    let bio = g
        .iter()
        .find(|gd| gd.datum.field == Field::Bio)
        .expect("bio golden");
    assert_eq!(
        bio.datum.value,
        DatumValue::Text("mathematician".to_string()),
        "a real value outranks a higher-authority unavailable"
    );

    // --- add_edge -> neighbors at depth 1 ---
    let assoc = pid(0x200);
    let ada_p = PersonBuilder::new(ada, t).build();
    let assoc_p = PersonBuilder::new(assoc, t).build();
    let edge = Edge::connect(
        EdgeId(Uuid::from_u128(0x300)),
        &ada_p,
        &assoc_p,
        Relation::Tagged,
        true,
        Confidence::certain(),
        sample_provenance(),
        None,
        valid(),
    )
    .expect("edge");
    repo.add_edge(t, &edge).await.expect("add_edge");
    let nbh = repo.neighbors(t, ada, Depth(1)).await.expect("neighbors");
    assert!(
        nbh.nodes.iter().any(|n| n.person == assoc && n.depth == 1),
        "associate at depth 1"
    );

    // --- undirected edges are followed BOTH ways; directed edges are NOT reversed ---
    let (u1, u2) = (pid(0x400), pid(0x401));
    repo.add_edge(t, &edge_fn(0x402, t, u1, u2, Relation::AppearsWith, false))
        .await
        .unwrap();
    assert!(has_neighbor(repo, t, u1, u2).await, "undirected forward");
    assert!(has_neighbor(repo, t, u2, u1).await, "undirected reverse");
    let (d1, d2) = (pid(0x410), pid(0x411));
    repo.add_edge(t, &edge_fn(0x412, t, d1, d2, Relation::Follows, true))
        .await
        .unwrap();
    assert!(has_neighbor(repo, t, d1, d2).await, "directed forward");
    assert!(
        !has_neighbor(repo, t, d2, d1).await,
        "directed edge is NOT reversed"
    );

    // --- expansion_neighbors: single-hop associates for the frontier pump (carry via + confidence) ---
    let en = repo
        .expansion_neighbors(t, ada)
        .await
        .expect("expansion_neighbors");
    let ada_assoc = en
        .iter()
        .find(|nb| nb.node == assoc)
        .expect("assoc is an expansion neighbour of ada");
    assert_eq!(
        ada_assoc.via,
        Some(EdgeId(Uuid::from_u128(0x300))),
        "carries the reaching edge id"
    );
    assert_eq!(
        ada_assoc.edge_confidence,
        Confidence::certain(),
        "carries the edge confidence (drives frontier ordering)"
    );
    assert!(
        repo.expansion_neighbors(t, assoc)
            .await
            .unwrap()
            .iter()
            .all(|nb| nb.node != ada),
        "a directed edge is NOT reversed for expansion either"
    );
    assert!(
        repo.expansion_neighbors(t, u1)
            .await
            .unwrap()
            .iter()
            .any(|nb| nb.node == u2)
            && repo
                .expansion_neighbors(t, u2)
                .await
                .unwrap()
                .iter()
                .any(|nb| nb.node == u1),
        "an undirected edge is an expansion neighbour BOTH ways"
    );

    // --- TWO parallel edges (same canonical pair, different relations) -> both current (edge_subject_id
    //     folds the relation), so expansion_neighbors returns both, in a TOTAL, deterministic order
    //     (edge_confidence desc, node asc, via asc) that is byte-identical fake<->Postgres. ---
    let (pa, pb) = (pid(0x500), pid(0x501));
    repo.add_edge(t, &edge_fn(0x511, t, pa, pb, Relation::Mentioned, true))
        .await
        .unwrap();
    repo.add_edge(t, &edge_fn(0x510, t, pa, pb, Relation::Tagged, true))
        .await
        .unwrap();
    let par = repo.expansion_neighbors(t, pa).await.unwrap();
    let par_vias: Vec<EdgeId> = par
        .iter()
        .filter(|nb| nb.node == pb)
        .map(|nb| nb.via.expect("via"))
        .collect();
    assert_eq!(
        par_vias,
        vec![
            EdgeId(Uuid::from_u128(0x510)),
            EdgeId(Uuid::from_u128(0x511))
        ],
        "parallel edges are returned in a deterministic total order (via asc), plan-independent"
    );

    // --- edges_among: FULL current-golden edges whose BOTH endpoints are in the node set ---
    let among = repo
        .edges_among(t, &[ada, assoc])
        .await
        .expect("edges_among");
    let ada_edge = among
        .iter()
        .find(|e| e.id == EdgeId(Uuid::from_u128(0x300)))
        .expect("the ada-assoc edge is returned");
    assert_eq!(ada_edge.src, ada);
    assert_eq!(ada_edge.dst, assoc);
    assert_eq!(
        ada_edge.relation,
        Relation::Tagged,
        "full relation reconstructed"
    );
    assert_eq!(
        ada_edge.provenance.source_id.as_str(),
        "public_web",
        "provenance seam reconstructed on the edge"
    );
    assert!(
        repo.edges_among(t, &[ada])
            .await
            .unwrap()
            .iter()
            .all(|e| e.id != EdgeId(Uuid::from_u128(0x300))),
        "an edge is excluded when an endpoint is outside the node set"
    );

    // --- diamond: min-depth dedupe + boundary flag. r->a->c and r->b->c (directed). ---
    let (r, na, nb, nc) = (pid(0x420), pid(0x421), pid(0x422), pid(0x423));
    repo.add_edge(t, &edge_fn(0x430, t, r, na, Relation::Tagged, true))
        .await
        .unwrap();
    repo.add_edge(t, &edge_fn(0x431, t, r, nb, Relation::Tagged, true))
        .await
        .unwrap();
    repo.add_edge(t, &edge_fn(0x432, t, na, nc, Relation::Tagged, true))
        .await
        .unwrap();
    repo.add_edge(t, &edge_fn(0x433, t, nb, nc, Relation::Tagged, true))
        .await
        .unwrap();
    let d1n = repo.neighbors(t, r, Depth(1)).await.unwrap();
    let a_node = d1n
        .nodes
        .iter()
        .find(|n| n.person == na)
        .expect("a at depth 1");
    assert_eq!(a_node.depth, 1);
    assert!(
        a_node.boundary,
        "a node at the depth cap with a further edge is boundary"
    );
    assert!(
        !d1n.nodes.iter().any(|n| n.person == nc),
        "c not reached at depth 1"
    );
    let d2n = repo.neighbors(t, r, Depth(2)).await.unwrap();
    let c_nodes: Vec<_> = d2n.nodes.iter().filter(|n| n.person == nc).collect();
    assert_eq!(c_nodes.len(), 1, "diamond node deduped to one entry");
    assert_eq!(c_nodes[0].depth, 2, "at its minimum depth");
    assert!(
        !c_nodes[0].boundary,
        "c has no further edges, so not boundary"
    );

    // --- empty neighborhood: an isolated node returns just the root ---
    let lonely = pid(0x999);
    let empty = repo
        .neighbors(t, lonely, Depth(3))
        .await
        .expect("empty neighbors");
    assert_eq!(empty.nodes.len(), 1);
    assert_eq!(empty.nodes[0].person, lonely);

    // --- self-loop cycle guard terminates ---
    let sl = pid(0x888);
    let sl_p = PersonBuilder::new(sl, t).build();
    let loop_edge = Edge::connect(
        EdgeId(Uuid::from_u128(0x889)),
        &sl_p,
        &sl_p,
        Relation::Mentioned,
        true,
        Confidence::certain(),
        sample_provenance(),
        None,
        valid(),
    )
    .expect("self-loop");
    repo.add_edge(t, &loop_edge).await.expect("add self-loop");
    let sl_nbh = repo
        .neighbors(t, sl, Depth(3))
        .await
        .expect("self-loop neighbors");
    assert_eq!(sl_nbh.nodes.len(), 1, "self-loop does not loop forever");

    // --- reversible merge: canonical = lowest UUIDv7; unmerge restores ---
    let (a, b) = (pid(0x10), pid(0x20)); // a < b
    let mid = repo
        .merge(
            t,
            a,
            b,
            DecidingFeatures::default(),
            Confidence::certain(),
            &sample_provenance(),
        )
        .await
        .expect("merge");
    assert_eq!(repo.canonical(t, b).await.unwrap(), a, "canonical = min");
    assert_eq!(repo.canonical(t, a).await.unwrap(), a);
    repo.unmerge(t, mid).await.expect("unmerge");
    assert_eq!(
        repo.canonical(t, b).await.unwrap(),
        b,
        "unmerge restores b's identity"
    );

    // --- as_of: both employer beliefs are visible at a far-future tx ---
    let hist = repo
        .as_of(
            t,
            SubjectRef::Person(ada),
            Timestamp::new(datetime!(2999-01-01 00:00:00 UTC)),
        )
        .await
        .expect("as_of");
    let employers = hist
        .iter()
        .filter(|a| a.predicate.as_str() == "employer")
        .count();
    assert_eq!(employers, 2, "both employer beliefs retained in the ledger");

    // --- rebuild_survivorship is idempotent ---
    let n = repo
        .rebuild_survivorship(
            t,
            SubjectRef::Person(ada),
            &application::Predicate("employer".to_string()),
        )
        .await
        .expect("rebuild");
    assert_eq!(n, 0, "rebuild is idempotent (no net change)");

    // --- tenant isolation: tenant B sees nothing from tenant A ---
    let t2 = TenantId(Uuid::from_u128(0xB));
    assert!(
        repo.golden(t2, SubjectRef::Person(ada))
            .await
            .unwrap()
            .is_empty(),
        "tenant B golden empty"
    );
    assert_eq!(
        repo.neighbors(t2, ada, Depth(2)).await.unwrap().nodes.len(),
        1,
        "tenant B neighbors sees no tenant-A edges"
    );
    assert!(
        repo.expansion_neighbors(t2, ada).await.unwrap().is_empty(),
        "tenant B sees no tenant-A expansion neighbours"
    );
}
