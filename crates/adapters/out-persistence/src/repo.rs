//! `PostgresPersonGraphRepo` — the Postgres implementation of the person-graph port. Every method
//! runs in a transaction that first binds `app.tenant` (RLS) and reads `tx_from` from the injected
//! `Clock`. Survivorship + canonical dedupe + BFS are computed in Rust (reusing P1's `golden`/
//! `canonicalize`) so the Postgres adapter and the in-memory reference store are byte-identical.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use application::{
    Assertion, GoldenDatum, NeighborNode, Neighborhood, PersonGraphRepo, Predicate, RepoError,
};
use async_trait::async_trait;
use domain::{
    AssertionId, Clock, Confidence, DecidingFeatures, Depth, Edge, EdgeId, IdGenerator, Neighbor,
    Person, PersonId, Provenance, SubjectRef, TenantId, Timestamp,
};
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

use crate::error::{map_json, map_sqlx};
use crate::mapping::{
    self, DatumRow, capture_method_str, edge_subject_id, object_kind_str, polarity_str,
    predicate_of_field, relation_str, subject_parts, subject_person,
};

/// SELECT list that hydrates a `DatumRow` (assertion JOINed to source).
const DATUM_COLS: &str = "a.assertion_id, a.tenant_id, a.subject_kind, a.subject_id, a.predicate, \
    a.value_json, a.polarity, a.confidence, a.prov_confidence, a.method, a.extractor, a.extractor_version, \
    a.valid_from, NULLIF(a.valid_to, 'infinity'::timestamptz) AS valid_to, \
    s.source_kind, s.origin_url, s.authority, s.captured_at";

/// The Postgres person-graph repository.
pub struct PostgresPersonGraphRepo {
    pool: PgPool,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGenerator>,
}

impl PostgresPersonGraphRepo {
    /// Wire a repo over a connected pool + the determinism seams.
    #[must_use]
    pub fn new(pool: PgPool, clock: Arc<dyn Clock>, ids: Arc<dyn IdGenerator>) -> Self {
        Self { pool, clock, ids }
    }
}

/// Bind `app.tenant` for the current transaction (RLS is FORCEd, so every query needs it).
pub(crate) async fn set_tenant(conn: &mut PgConnection, tenant: TenantId) -> Result<(), RepoError> {
    sqlx::query("SELECT set_config('app.tenant', $1, true)")
        .bind(tenant.0.to_string())
        .execute(conn)
        .await
        .map_err(map_sqlx)?;
    Ok(())
}

/// Insert one source row for a provenance capture; returns the minted source id.
pub(crate) async fn insert_source(
    conn: &mut PgConnection,
    tenant: TenantId,
    source_id: Uuid,
    prov: &Provenance,
    tx_from: time::OffsetDateTime,
) -> Result<(), RepoError> {
    sqlx::query(
        "INSERT INTO source(source_id, tenant_id, source_kind, origin_url, method, authority, captured_at, tx_from) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(source_id)
    .bind(tenant.0)
    .bind(prov.source_id.as_str())
    .bind(prov.source_url.as_str())
    .bind(capture_method_str(prov.method))
    .bind(i16::from(prov.source_authority.0))
    .bind(prov.captured_at.instant())
    .bind(tx_from)
    .execute(conn)
    .await
    .map_err(map_sqlx)?;
    Ok(())
}

/// Recompute `is_current` for a `(canonical(subject), predicate)` datum slice using P1's `golden`.
/// Returns the number of rows whose flag actually flipped (0 when idempotent).
pub(crate) async fn rebuild_slice(
    conn: &mut PgConnection,
    tenant: TenantId,
    subject: SubjectRef,
    predicate: &str,
) -> Result<usize, RepoError> {
    let canon: Uuid = sqlx::query_scalar("SELECT canonical_person($1, $2)")
        .bind(tenant.0)
        .bind(subject_person(subject).0)
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx)?;

    let sql = format!(
        "SELECT {DATUM_COLS} FROM assertion a JOIN source s ON a.source_id = s.source_id \
         WHERE a.tenant_id = $1 AND a.predicate = $2 AND a.subject_kind IN ('person','identity') \
           AND a.polarity = 'asserted' AND a.tx_to = 'infinity' \
           AND canonical_person($1, a.subject_id) = $3"
    );
    let rows: Vec<DatumRow> = sqlx::query_as(&sql)
        .bind(tenant.0)
        .bind(predicate)
        .bind(canon)
        .fetch_all(&mut *conn)
        .await
        .map_err(map_sqlx)?;

    let datums = rows
        .into_iter()
        .map(DatumRow::into_datum)
        .collect::<Result<Vec<_>, _>>()?;
    // Real values outrank any 'unavailable'; unavailable wins only when it is the sole candidate.
    let real: Vec<domain::Datum> = datums
        .iter()
        .filter(|d| !matches!(d.value, domain::DatumValue::Unavailable(_)))
        .cloned()
        .collect();
    let pool = if real.is_empty() { datums } else { real };
    let winner: Option<Uuid> = domain::golden(&pool).map(|d| d.id.0);

    let mut flips = 0u64;
    // 1) Clear the losers (those currently true that are not the winner).
    let clear_sql = "UPDATE assertion SET is_current = false \
         WHERE tenant_id = $1 AND predicate = $2 AND subject_kind IN ('person','identity') \
           AND tx_to = 'infinity' AND canonical_person($1, subject_id) = $3 \
           AND is_current AND ($4::uuid IS NULL OR assertion_id <> $4)";
    flips += sqlx::query(clear_sql)
        .bind(tenant.0)
        .bind(predicate)
        .bind(canon)
        .bind(winner)
        .execute(&mut *conn)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
    // 2) Set the winner (if any) current.
    if let Some(w) = winner {
        flips += sqlx::query(
            "UPDATE assertion SET is_current = true WHERE assertion_id = $1 AND tenant_id = $2 AND NOT is_current",
        )
        .bind(w)
        .bind(tenant.0)
        .execute(&mut *conn)
        .await
        .map_err(map_sqlx)?
        .rows_affected();
    }
    Ok(flips as usize)
}

/// Recompute `is_current` for a single edge group (edges sharing an `edge_subject_id`).
pub(crate) async fn rebuild_edge(
    conn: &mut PgConnection,
    tenant: TenantId,
    subject_id: Uuid,
) -> Result<(), RepoError> {
    let winner: Option<Uuid> = sqlx::query_scalar(
        "SELECT a.assertion_id FROM assertion a JOIN source s ON a.source_id = s.source_id \
         WHERE a.tenant_id = $1 AND a.subject_kind = 'edge' AND a.subject_id = $2 \
           AND a.tx_to = 'infinity' AND a.polarity = 'asserted' \
         ORDER BY a.confidence DESC, s.authority DESC, s.captured_at DESC, (a.extractor_version)::int DESC, a.assertion_id ASC \
         LIMIT 1",
    )
    .bind(tenant.0)
    .bind(subject_id)
    .fetch_optional(&mut *conn)
    .await
    .map_err(map_sqlx)?;

    sqlx::query(
        "UPDATE assertion SET is_current = false WHERE tenant_id = $1 AND subject_kind = 'edge' \
           AND subject_id = $2 AND tx_to = 'infinity' AND is_current AND ($3::uuid IS NULL OR assertion_id <> $3)",
    )
    .bind(tenant.0)
    .bind(subject_id)
    .bind(winner)
    .execute(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    if let Some(w) = winner {
        sqlx::query("UPDATE assertion SET is_current = true WHERE assertion_id = $1 AND tenant_id = $2 AND NOT is_current")
            .bind(w)
            .bind(tenant.0)
            .execute(&mut *conn)
            .await
            .map_err(map_sqlx)?;
    }
    Ok(())
}

/// Rebuild every predicate slice across a canonical component (after a merge/unmerge).
async fn rebuild_component(
    conn: &mut PgConnection,
    tenant: TenantId,
    anchor: PersonId,
) -> Result<(), RepoError> {
    let canon: Uuid = sqlx::query_scalar("SELECT canonical_person($1, $2)")
        .bind(tenant.0)
        .bind(anchor.0)
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx)?;
    let predicates: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT predicate FROM assertion \
         WHERE tenant_id = $1 AND subject_kind IN ('person','identity') AND tx_to = 'infinity' \
           AND canonical_person($1, subject_id) = $2",
    )
    .bind(tenant.0)
    .bind(canon)
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx)?;
    for p in predicates {
        rebuild_slice(conn, tenant, SubjectRef::Person(PersonId(canon)), &p).await?;
    }
    Ok(())
}

#[async_trait]
impl PersonGraphRepo for PostgresPersonGraphRepo {
    async fn upsert_person(
        &self,
        tenant: TenantId,
        person: &Person,
        prov: &Provenance,
    ) -> Result<PersonId, RepoError> {
        if let Some(name) = &person.display_name {
            let datum = domain::Datum {
                id: domain::DatumId(self.ids.next_id()),
                tenant,
                subject: SubjectRef::Person(person.id),
                field: domain::Field::Name,
                value: domain::DatumValue::Text(name.clone()),
                polarity: domain::Polarity::Asserted,
                confidence: prov.confidence,
                provenance: prov.clone(),
                source_span: None,
                valid_time: domain::ValidInterval {
                    from: Timestamp::new(self.clock.now()),
                    to: None,
                },
            };
            self.upsert_datum(tenant, &datum).await?;
        }
        Ok(person.id)
    }

    async fn upsert_datum(
        &self,
        tenant: TenantId,
        datum: &domain::Datum,
    ) -> Result<AssertionId, RepoError> {
        let now = self.clock.now();
        let source_id = self.ids.next_id();
        let (sk, sid) = subject_parts(datum.subject);
        let predicate = predicate_of_field(&datum.field);
        let value_json = serde_json::to_value(&datum.value).map_err(map_json)?;
        let valid_to = datum.valid_time.to.map(Timestamp::instant);

        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        insert_source(&mut tx, tenant, source_id, &datum.provenance, now).await?;
        sqlx::query(
            "INSERT INTO assertion(assertion_id, tenant_id, subject_kind, subject_id, predicate, object_kind, \
                value_json, polarity, source_id, extractor, extractor_version, method, confidence, prov_confidence, valid_from, valid_to, tx_from) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15, COALESCE($16::timestamptz, 'infinity'::timestamptz), $17)",
        )
        .bind(datum.id.0)
        .bind(tenant.0)
        .bind(sk)
        .bind(sid)
        .bind(&predicate)
        .bind(object_kind_str(&datum.value))
        .bind(&value_json)
        .bind(polarity_str(datum.polarity))
        .bind(source_id)
        .bind(&datum.provenance.extractor.name)
        .bind(datum.provenance.extractor.version.0.to_string())
        .bind(capture_method_str(datum.provenance.method))
        .bind(datum.confidence.value())
        .bind(datum.provenance.confidence.value())
        .bind(datum.valid_time.from.instant())
        .bind(valid_to)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        rebuild_slice(&mut tx, tenant, datum.subject, &predicate).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(mapping::assertion_id_of(datum.id.0))
    }

    async fn add_edge(&self, tenant: TenantId, edge: &Edge) -> Result<AssertionId, RepoError> {
        let now = self.clock.now();
        let source_id = self.ids.next_id();
        let subject_id = edge_subject_id(tenant, edge);
        let relation = relation_str(&edge.relation);
        let value_json = serde_json::to_value(&edge.relation).map_err(map_json)?;

        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        insert_source(&mut tx, tenant, source_id, &edge.provenance, now).await?;
        sqlx::query(
            "INSERT INTO assertion(assertion_id, tenant_id, subject_kind, subject_id, predicate, object_kind, \
                value_json, polarity, edge_src, edge_dst, relation, directed, source_id, extractor, extractor_version, method, confidence, prov_confidence, valid_from, tx_from) \
             VALUES ($1,$2,'edge',$3,$4,'edge_target',$5,'asserted',$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17)",
        )
        .bind(edge.id.0)
        .bind(tenant.0)
        .bind(subject_id)
        .bind(&relation)
        .bind(&value_json)
        .bind(edge.src.0)
        .bind(edge.dst.0)
        .bind(&relation)
        .bind(edge.directed)
        .bind(source_id)
        .bind(&edge.provenance.extractor.name)
        .bind(edge.provenance.extractor.version.0.to_string())
        .bind(capture_method_str(edge.provenance.method))
        .bind(edge.confidence.value())
        .bind(edge.provenance.confidence.value())
        .bind(edge.valid_time.from.instant())
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        rebuild_edge(&mut tx, tenant, subject_id).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(mapping::assertion_id_of(edge.id.0))
    }

    async fn neighbors(
        &self,
        tenant: TenantId,
        of: PersonId,
        depth: Depth,
    ) -> Result<Neighborhood, RepoError> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        let root: Uuid = sqlx::query_scalar("SELECT canonical_person($1, $2)")
            .bind(tenant.0)
            .bind(of.0)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        // All current-golden non-same_as edges, endpoints canonical-resolved.
        let edges = sqlx::query(
            "SELECT canonical_person($1, edge_src) AS cs, canonical_person($1, edge_dst) AS cd, directed \
             FROM assertion WHERE tenant_id = $1 AND subject_kind = 'edge' AND relation <> 'same_as' \
               AND tx_to = 'infinity' AND is_current",
        )
        .bind(tenant.0)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;

        let mut adj: BTreeMap<PersonId, BTreeSet<PersonId>> = BTreeMap::new();
        for r in &edges {
            let cs = PersonId(r.get::<Uuid, _>("cs"));
            let cd = PersonId(r.get::<Uuid, _>("cd"));
            let directed: bool = r.get("directed");
            adj.entry(cs).or_default().insert(cd);
            if !directed {
                adj.entry(cd).or_default().insert(cs);
            }
        }

        let root = PersonId(root);
        let cap = depth.0;
        let mut min_depth: BTreeMap<PersonId, u16> = BTreeMap::new();
        min_depth.insert(root, 0);
        let mut queue: VecDeque<(PersonId, u16)> = VecDeque::new();
        queue.push_back((root, 0));
        while let Some((node, d)) = queue.pop_front() {
            if d >= cap {
                continue;
            }
            if let Some(nbrs) = adj.get(&node) {
                for &nb in nbrs {
                    if let std::collections::btree_map::Entry::Vacant(slot) = min_depth.entry(nb) {
                        slot.insert(d + 1);
                        queue.push_back((nb, d + 1));
                    }
                }
            }
        }
        let mut nodes: Vec<NeighborNode> = min_depth
            .iter()
            .map(|(&person, &d)| NeighborNode {
                person,
                depth: d,
                boundary: d == cap
                    && adj
                        .get(&person)
                        .is_some_and(|nbrs| nbrs.iter().any(|n| !min_depth.contains_key(n))),
            })
            .collect();
        nodes.sort_by_key(|n| (n.depth, n.person));
        Ok(Neighborhood { root, nodes })
    }

    async fn expansion_neighbors(
        &self,
        tenant: TenantId,
        node: PersonId,
    ) -> Result<Vec<Neighbor>, RepoError> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        let target: Uuid = sqlx::query_scalar("SELECT canonical_person($1, $2)")
            .bind(tenant.0)
            .bind(node.0)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        // Current-golden non-same_as edges incident to `target` (canonical): `src` for a directed
        // edge, either endpoint undirected. Carry the edge id (`via`) + confidence for the frontier.
        let rows = sqlx::query(
            "SELECT assertion_id, canonical_person($1, edge_src) AS cs, \
                    canonical_person($1, edge_dst) AS cd, directed, confidence \
             FROM assertion WHERE tenant_id = $1 AND subject_kind = 'edge' AND relation <> 'same_as' \
               AND tx_to = 'infinity' AND is_current \
               AND (canonical_person($1, edge_src) = $2 \
                    OR (NOT directed AND canonical_person($1, edge_dst) = $2))",
        )
        .bind(tenant.0)
        .bind(target)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;

        let target = PersonId(target);
        let mut out: Vec<Neighbor> = rows
            .iter()
            .filter_map(|r| {
                let cs = PersonId(r.get::<Uuid, _>("cs"));
                let cd = PersonId(r.get::<Uuid, _>("cd"));
                let directed: bool = r.get("directed");
                let other = if cs == target {
                    cd
                } else if !directed && cd == target {
                    cs
                } else {
                    return None;
                };
                if other == target {
                    return None; // self-loop
                }
                Some(Neighbor {
                    node: other,
                    via: Some(EdgeId(r.get::<Uuid, _>("assertion_id"))),
                    edge_confidence: Confidence::clamp(r.get::<f64, _>("confidence")),
                })
            })
            .collect();
        // Total order (edge_confidence desc, node asc, via asc): `via` is a unique edge id, so the
        // raw read is byte-identical to the in-memory fake even for two parallel edges of the same
        // canonical pair (which need no SQL ORDER BY given this total Rust key).
        out.sort_by(|a, b| {
            b.edge_confidence
                .cmp(&a.edge_confidence)
                .then_with(|| a.node.cmp(&b.node))
                .then_with(|| a.via.cmp(&b.via))
        });
        Ok(out)
    }

    async fn edges_among(
        &self,
        tenant: TenantId,
        nodes: &[PersonId],
    ) -> Result<Vec<Edge>, RepoError> {
        let ids: Vec<Uuid> = nodes.iter().map(|p| p.0).collect();
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        // Current-golden non-same_as edges whose BOTH canonical endpoints are in `nodes`.
        let rows: Vec<mapping::EdgeRow> = sqlx::query_as(
            "SELECT a.assertion_id, a.tenant_id, \
                    canonical_person($1, a.edge_src) AS csrc, canonical_person($1, a.edge_dst) AS cdst, \
                    a.relation, a.directed, a.confidence, a.prov_confidence, a.method, a.extractor, \
                    a.extractor_version, a.valid_from, NULLIF(a.valid_to, 'infinity'::timestamptz) AS valid_to, \
                    s.source_kind, s.origin_url, s.authority, s.captured_at \
             FROM assertion a JOIN source s ON a.source_id = s.source_id \
             WHERE a.tenant_id = $1 AND a.subject_kind = 'edge' AND a.relation <> 'same_as' \
               AND a.tx_to = 'infinity' AND a.is_current \
               AND canonical_person($1, a.edge_src) = ANY($2) \
               AND canonical_person($1, a.edge_dst) = ANY($2)",
        )
        .bind(tenant.0)
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;

        let mut edges = rows
            .into_iter()
            .map(mapping::EdgeRow::into_edge)
            .collect::<Result<Vec<_>, _>>()?;
        edges.sort_by_key(|e| e.id.0);
        Ok(edges)
    }

    async fn golden(
        &self,
        tenant: TenantId,
        subject: SubjectRef,
    ) -> Result<Vec<GoldenDatum>, RepoError> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        let canon: Uuid = sqlx::query_scalar("SELECT canonical_person($1, $2)")
            .bind(tenant.0)
            .bind(subject_person(subject).0)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        let sql = format!(
            "SELECT {DATUM_COLS} FROM assertion a JOIN source s ON a.source_id = s.source_id \
             WHERE a.tenant_id = $1 AND a.subject_kind IN ('person','identity') AND a.is_current \
               AND a.tx_to = 'infinity' AND canonical_person($1, a.subject_id) = $2"
        );
        let rows: Vec<DatumRow> = sqlx::query_as(&sql)
            .bind(tenant.0)
            .bind(canon)
            .fetch_all(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;

        let mut out: Vec<GoldenDatum> = rows
            .into_iter()
            .map(|r| {
                r.into_datum().map(|datum| GoldenDatum {
                    canonical: PersonId(canon),
                    datum,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        out.sort_by(|a, b| {
            predicate_of_field(&a.datum.field).cmp(&predicate_of_field(&b.datum.field))
        });
        Ok(out)
    }

    async fn canonical(&self, tenant: TenantId, id: PersonId) -> Result<PersonId, RepoError> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        let canon: Uuid = sqlx::query_scalar("SELECT canonical_person($1, $2)")
            .bind(tenant.0)
            .bind(id.0)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(PersonId(canon))
    }

    async fn merge(
        &self,
        tenant: TenantId,
        a: PersonId,
        b: PersonId,
        features: DecidingFeatures,
        confidence: Confidence,
        prov: &Provenance,
    ) -> Result<AssertionId, RepoError> {
        let now = self.clock.now();
        let assertion_id = self.ids.next_id();
        let source_id = self.ids.next_id();
        let value_json = serde_json::to_value(&features).map_err(map_json)?;

        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        insert_source(&mut tx, tenant, source_id, prov, now).await?;
        sqlx::query(
            "INSERT INTO assertion(assertion_id, tenant_id, subject_kind, subject_id, predicate, object_kind, \
                value_json, polarity, edge_src, edge_dst, relation, directed, source_id, extractor, extractor_version, method, confidence, prov_confidence, is_current, valid_from, tx_from) \
             VALUES ($1,$2,'edge',$1,'same_as','edge_target',$3,'asserted',$4,$5,'same_as',false,$6,'deterministic.merge','1',$7,$8,$9,true,$10,$10)",
        )
        .bind(assertion_id)
        .bind(tenant.0)
        .bind(&value_json)
        .bind(a.0)
        .bind(b.0)
        .bind(source_id)
        .bind(capture_method_str(prov.method))
        .bind(confidence.value())
        .bind(prov.confidence.value())
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        rebuild_component(&mut tx, tenant, a).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(mapping::assertion_id_of(assertion_id))
    }

    async fn unmerge(
        &self,
        tenant: TenantId,
        merge_assertion: AssertionId,
    ) -> Result<(), RepoError> {
        let now = self.clock.now();
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        // Capture the endpoints before closing so we can rebuild both re-split components.
        let row = sqlx::query(
            "SELECT edge_src, edge_dst FROM assertion WHERE assertion_id = $1 AND tenant_id = $2 AND relation = 'same_as' AND tx_to = 'infinity'",
        )
        .bind(merge_assertion.0)
        .bind(tenant.0)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        let Some(row) = row else {
            return Err(RepoError::NotFound);
        };
        let (a, b): (Uuid, Uuid) = (row.get("edge_src"), row.get("edge_dst"));
        // GREATEST(tx_from + 1µs, now) keeps tx_from < tx_to even when the injected Clock is fixed
        // (a degenerate merge-then-unmerge "same instant"); in production `now` advances and wins.
        sqlx::query(
            "UPDATE assertion SET tx_to = GREATEST(tx_from + interval '1 microsecond', $1), is_current = false \
             WHERE assertion_id = $2 AND tenant_id = $3",
        )
        .bind(now)
        .bind(merge_assertion.0)
        .bind(tenant.0)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        rebuild_component(&mut tx, tenant, PersonId(a)).await?;
        rebuild_component(&mut tx, tenant, PersonId(b)).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(())
    }

    async fn rebuild_survivorship(
        &self,
        tenant: TenantId,
        subject: SubjectRef,
        predicate: &Predicate,
    ) -> Result<usize, RepoError> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        let flips = rebuild_slice(&mut tx, tenant, subject, predicate.as_str()).await?;
        tx.commit().await.map_err(map_sqlx)?;
        Ok(flips)
    }

    async fn as_of(
        &self,
        tenant: TenantId,
        subject: SubjectRef,
        tx_at: Timestamp,
    ) -> Result<Vec<Assertion>, RepoError> {
        let (sk, sid) = subject_parts(subject);
        let mut tx = self.pool.begin().await.map_err(map_sqlx)?;
        set_tenant(&mut tx, tenant).await?;
        let rows = sqlx::query(
            "SELECT assertion_id, predicate, value_json, polarity, confidence, is_current, tx_from, \
                NULLIF(tx_to, 'infinity'::timestamptz) AS tx_to \
             FROM assertion WHERE tenant_id = $1 AND subject_kind = $2 AND subject_id = $3 \
               AND tx_from <= $4 AND (tx_to = 'infinity' OR $4 < tx_to) ORDER BY assertion_id",
        )
        .bind(tenant.0)
        .bind(sk)
        .bind(sid)
        .bind(tx_at.instant())
        .fetch_all(&mut *tx)
        .await
        .map_err(map_sqlx)?;
        tx.commit().await.map_err(map_sqlx)?;

        rows.into_iter()
            .map(|r| {
                let value: domain::DatumValue =
                    serde_json::from_value(r.get("value_json")).map_err(map_json)?;
                Ok(Assertion {
                    assertion_id: AssertionId(r.get("assertion_id")),
                    subject,
                    predicate: Predicate(r.get::<String, _>("predicate")),
                    value,
                    polarity: mapping::polarity_from(&r.get::<String, _>("polarity")),
                    confidence: Confidence::clamp(r.get::<f64, _>("confidence")),
                    is_current: r.get("is_current"),
                    tx_from: Timestamp::new(r.get("tx_from")),
                    tx_to: r
                        .get::<Option<time::OffsetDateTime>, _>("tx_to")
                        .map(Timestamp::new),
                })
            })
            .collect()
    }
}
