//! In-memory reference implementations of the P2 persistence ports. These replicate the store
//! semantics — append-only bitemporal ledger, Rust survivorship (reusing P1's `golden`), canonical
//! resolution (reusing P1's `canonicalize`), the one-current-golden invariant, BFS neighbors with a
//! cycle guard + boundary flags, reversible merge, and hard tenant isolation — so the shared
//! contract suite proves the Postgres adapter (slice B) cannot drift from this reference.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};

use application::{
    AccessEntry, AccessFilter, AccessLog, Assertion, GoldenDatum, NeighborNode, Neighborhood,
    PersonGraphRepo, Predicate, RepoError,
};
use async_trait::async_trait;
use domain::{
    AssertionId, Clock, Confidence, Datum, DatumValue, DecidingFeatures, Depth, Edge, Field,
    IdGenerator, MergeRouting, Neighbor, Person, PersonId, Polarity, Provenance, Relation, SameAs,
    SubjectRef, TenantId, Timestamp, canonicalize, golden,
};
use uuid::Uuid;

/// One immutable ledger row (a single belief).
#[derive(Clone)]
struct Row {
    assertion_id: AssertionId,
    tenant: TenantId,
    fact: Fact,
    is_current: bool,
    tx_from: Timestamp,
    tx_to: Option<Timestamp>, // None == infinity == still believed
}

/// What a row asserts.
#[derive(Clone)]
enum Fact {
    Datum(Datum),
    Edge { edge: Edge, subject_id: Uuid },
    SameAs(SameAs),
}

/// The deterministic edge subject id: `uuid_v5(tenant, endpoint_a, endpoint_b, relation, directed)`
/// with endpoints canonically ordered for an undirected edge so `A-B` and `B-A` collapse to one id.
fn edge_subject_id(tenant: TenantId, edge: &Edge) -> Uuid {
    let (a, b) = if edge.directed || edge.src.0 <= edge.dst.0 {
        (edge.src, edge.dst)
    } else {
        (edge.dst, edge.src)
    };
    let mut name = Vec::with_capacity(64);
    name.extend_from_slice(tenant.0.as_bytes());
    name.extend_from_slice(a.0.as_bytes());
    name.extend_from_slice(b.0.as_bytes());
    name.extend_from_slice(
        serde_json::to_string(&edge.relation)
            .unwrap_or_default()
            .as_bytes(),
    );
    name.push(u8::from(edge.directed));
    Uuid::new_v5(&Uuid::NAMESPACE_OID, &name)
}

/// The predicate string for a field (mirrors the SQL `predicate` column).
fn predicate_of_field(f: &Field) -> String {
    match f {
        Field::Other(s) => s.to_string(),
        other => serde_json::to_value(other)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default(),
    }
}

/// The datum subject as a `PersonId` (identities collapse onto their person id space here).
fn subject_person(s: SubjectRef) -> PersonId {
    match s {
        SubjectRef::Person(p) => p,
        SubjectRef::Identity(i) => PersonId(i.0),
    }
}

/// The in-memory person-graph repository. Deterministic; injected `Clock`/`IdGenerator`.
pub struct InMemoryPersonGraphRepo {
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGenerator>,
    ledger: Mutex<Vec<Row>>,
}

impl InMemoryPersonGraphRepo {
    /// Build a repo with injected seams.
    #[must_use]
    pub fn new(clock: Arc<dyn Clock>, ids: Arc<dyn IdGenerator>) -> Self {
        Self {
            clock,
            ids,
            ledger: Mutex::new(Vec::new()),
        }
    }

    fn now(&self) -> Timestamp {
        Timestamp::new(self.clock.now())
    }

    /// Current-belief same_as assertions for a tenant, as P1 `SameAs` values (for `canonicalize`).
    fn same_as_rows(ledger: &[Row], tenant: TenantId) -> Vec<SameAs> {
        ledger
            .iter()
            .filter(|r| r.tenant == tenant && r.tx_to.is_none())
            .filter_map(|r| match &r.fact {
                Fact::SameAs(s) => Some(s.clone()),
                _ => None,
            })
            .collect()
    }

    fn canonical_of(ledger: &[Row], tenant: TenantId, id: PersonId) -> PersonId {
        let map = canonicalize(&Self::same_as_rows(ledger, tenant));
        map.get(&id).copied().unwrap_or(id)
    }

    /// Recompute `is_current` for the `(canonical(subject), predicate)` datum slice via P1's order.
    fn rebuild_datum_slice(ledger: &mut [Row], tenant: TenantId, canon: PersonId, predicate: &str) {
        // Snapshot the same_as map once (canonicalize borrows the ledger immutably).
        let same_as = ledger
            .iter()
            .filter(|r| r.tenant == tenant && r.tx_to.is_none())
            .filter_map(|r| match &r.fact {
                Fact::SameAs(s) => Some(s.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        let cmap = canonicalize(&same_as);
        let canon_of = |p: PersonId| cmap.get(&p).copied().unwrap_or(p);

        // Gather competing current-belief asserted datums in this canonical slice.
        let mut candidates: Vec<(usize, Datum)> = Vec::new();
        for (idx, r) in ledger.iter().enumerate() {
            if r.tenant != tenant || r.tx_to.is_some() {
                continue;
            }
            if let Fact::Datum(d) = &r.fact
                && d.polarity == Polarity::Asserted
                && canon_of(subject_person(d.subject)) == canon
                && predicate_of_field(&d.field) == predicate
            {
                candidates.push((idx, d.clone()));
            }
        }

        // Winner: prefer a real value; an `Unavailable` only wins when no real value exists.
        let real: Vec<Datum> = candidates
            .iter()
            .map(|(_, d)| d.clone())
            .filter(|d| !matches!(d.value, DatumValue::Unavailable(_)))
            .collect();
        let pool: Vec<Datum> = if real.is_empty() {
            candidates.iter().map(|(_, d)| d.clone()).collect()
        } else {
            real
        };
        let winner_id = golden(&pool).map(|d| d.id);

        for (idx, d) in &candidates {
            ledger[*idx].is_current = winner_id == Some(d.id);
        }
    }

    /// Recompute `is_current` for edges sharing an `edge_subject_id` (P1 survivorship order).
    fn rebuild_edge(ledger: &mut [Row], tenant: TenantId, subject_id: Uuid) {
        let mut group: Vec<(usize, Edge)> = Vec::new();
        for (idx, r) in ledger.iter().enumerate() {
            if r.tenant != tenant || r.tx_to.is_some() {
                continue;
            }
            if let Fact::Edge {
                edge,
                subject_id: sid,
            } = &r.fact
                && *sid == subject_id
            {
                group.push((idx, edge.clone()));
            }
        }
        // Lowest key wins: confidence desc -> authority desc -> captured desc -> version desc -> id asc.
        let winner = group.iter().min_by_key(|(_, e)| {
            (
                Reverse(e.confidence),
                Reverse(e.provenance.source_authority),
                Reverse(e.provenance.captured_at),
                Reverse(e.provenance.extractor.version),
                e.id.0,
            )
        });
        let winner_id = winner.map(|(_, e)| e.id.0);
        for (idx, e) in &group {
            ledger[*idx].is_current = Some(e.id.0) == winner_id;
        }
    }

    fn rebuild_all(ledger: &mut [Row], tenant: TenantId) {
        // Every datum slice + every edge group in the tenant.
        let mut datum_slices: BTreeSet<(u128, String)> = BTreeSet::new();
        let mut edge_ids: BTreeSet<Uuid> = BTreeSet::new();
        // Snapshot the canonical map for grouping keys.
        let same_as = Self::same_as_rows(ledger, tenant);
        let cmap = canonicalize(&same_as);
        for r in ledger.iter() {
            if r.tenant != tenant || r.tx_to.is_some() {
                continue;
            }
            match &r.fact {
                Fact::Datum(d) => {
                    let canon = cmap
                        .get(&subject_person(d.subject))
                        .copied()
                        .unwrap_or_else(|| subject_person(d.subject));
                    datum_slices.insert((canon.0.as_u128(), predicate_of_field(&d.field)));
                }
                Fact::Edge { subject_id, .. } => {
                    edge_ids.insert(*subject_id);
                }
                Fact::SameAs(_) => {}
            }
        }
        for (canon_u128, pred) in datum_slices {
            Self::rebuild_datum_slice(ledger, tenant, PersonId(Uuid::from_u128(canon_u128)), &pred);
        }
        for sid in edge_ids {
            Self::rebuild_edge(ledger, tenant, sid);
        }
    }
}

#[async_trait]
impl PersonGraphRepo for InMemoryPersonGraphRepo {
    async fn upsert_person(
        &self,
        tenant: TenantId,
        person: &Person,
        prov: &Provenance,
    ) -> Result<PersonId, RepoError> {
        if let Some(name) = &person.display_name {
            let datum = Datum {
                id: domain::DatumId(self.ids.next_id()),
                tenant,
                subject: SubjectRef::Person(person.id),
                field: Field::Name,
                value: DatumValue::Text(name.clone()),
                polarity: Polarity::Asserted,
                confidence: prov.confidence,
                provenance: prov.clone(),
                source_span: None,
                valid_time: domain::ValidInterval {
                    from: self.now(),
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
        datum: &Datum,
    ) -> Result<AssertionId, RepoError> {
        let id = AssertionId(datum.id.0);
        let mut ledger = self.ledger.lock().expect("ledger");
        ledger.push(Row {
            assertion_id: id,
            tenant,
            fact: Fact::Datum(datum.clone()),
            is_current: false,
            tx_from: self.now(),
            tx_to: None,
        });
        let canon = Self::canonical_of(&ledger, tenant, subject_person(datum.subject));
        Self::rebuild_datum_slice(
            &mut ledger,
            tenant,
            canon,
            &predicate_of_field(&datum.field),
        );
        Ok(id)
    }

    async fn add_edge(&self, tenant: TenantId, edge: &Edge) -> Result<AssertionId, RepoError> {
        let id = AssertionId(edge.id.0);
        let subject_id = edge_subject_id(tenant, edge);
        let mut ledger = self.ledger.lock().expect("ledger");
        ledger.push(Row {
            assertion_id: id,
            tenant,
            fact: Fact::Edge {
                edge: edge.clone(),
                subject_id,
            },
            is_current: false,
            tx_from: self.now(),
            tx_to: None,
        });
        Self::rebuild_edge(&mut ledger, tenant, subject_id);
        Ok(id)
    }

    async fn neighbors(
        &self,
        tenant: TenantId,
        of: PersonId,
        depth: Depth,
    ) -> Result<Neighborhood, RepoError> {
        let ledger = self.ledger.lock().expect("ledger");
        let same_as = Self::same_as_rows(&ledger, tenant);
        let cmap = canonicalize(&same_as);
        let canon = |p: PersonId| cmap.get(&p).copied().unwrap_or(p);
        let root = canon(of);

        // Adjacency over current-golden non-same_as edges (undirected followed both ways).
        let mut adj: BTreeMap<PersonId, BTreeSet<PersonId>> = BTreeMap::new();
        for r in ledger.iter() {
            if r.tenant != tenant || r.tx_to.is_some() || !r.is_current {
                continue;
            }
            if let Fact::Edge { edge, .. } = &r.fact
                && !matches!(edge.relation, Relation::SameAs)
            {
                let (cs, cd) = (canon(edge.src), canon(edge.dst));
                adj.entry(cs).or_default().insert(cd);
                if !edge.directed {
                    adj.entry(cd).or_default().insert(cs);
                }
            }
        }

        // BFS with min-depth dedupe + cycle guard.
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

        // Boundary: a node at the depth cap with a golden edge to a not-yet-discovered canonical node.
        let mut nodes: Vec<NeighborNode> = min_depth
            .iter()
            .map(|(&person, &d)| {
                let boundary = d == cap
                    && adj
                        .get(&person)
                        .is_some_and(|nbrs| nbrs.iter().any(|n| !min_depth.contains_key(n)));
                NeighborNode {
                    person,
                    depth: d,
                    boundary,
                }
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
        let ledger = self.ledger.lock().expect("ledger");
        let cmap = canonicalize(&Self::same_as_rows(&ledger, tenant));
        let canon = |p: PersonId| cmap.get(&p).copied().unwrap_or(p);
        let target = canon(node);
        // Current-golden, non-same_as edges where `node` (canonically) is an endpoint: `src` for a
        // directed edge, either endpoint for an undirected one. The OTHER (canonical) endpoint is
        // the associate; carry the edge id (`via`) + confidence for the frontier's ordering.
        let mut out: Vec<Neighbor> = ledger
            .iter()
            .filter(|r| r.tenant == tenant && r.tx_to.is_none() && r.is_current)
            .filter_map(|r| match &r.fact {
                Fact::Edge { edge, .. } if !matches!(edge.relation, Relation::SameAs) => {
                    let (cs, cd) = (canon(edge.src), canon(edge.dst));
                    let other = if cs == target {
                        cd
                    } else if !edge.directed && cd == target {
                        cs
                    } else {
                        return None;
                    };
                    if other == target {
                        return None; // self-loop (the frontier skips it too)
                    }
                    Some(Neighbor {
                        node: other,
                        via: Some(edge.id),
                        edge_confidence: edge.confidence,
                    })
                }
                _ => None,
            })
            .collect();
        // Total order (edge_confidence desc, node asc, via asc): the `via` edge id is unique, so the
        // order is fully determined regardless of ledger/scan order — byte-identical to the Postgres
        // adapter even when two parallel edges connect the same canonical pair. The frontier re-sorts
        // anyway, but a total key keeps the raw read deterministic (anti-drift).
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
        let set: BTreeSet<PersonId> = nodes.iter().copied().collect();
        let ledger = self.ledger.lock().expect("ledger");
        let cmap = canonicalize(&Self::same_as_rows(&ledger, tenant));
        let canon = |p: PersonId| cmap.get(&p).copied().unwrap_or(p);
        let mut edges: Vec<Edge> = ledger
            .iter()
            .filter(|r| r.tenant == tenant && r.tx_to.is_none() && r.is_current)
            .filter_map(|r| match &r.fact {
                Fact::Edge { edge, .. } if !matches!(edge.relation, Relation::SameAs) => {
                    let (cs, cd) = (canon(edge.src), canon(edge.dst));
                    if set.contains(&cs) && set.contains(&cd) {
                        // Rewrite endpoints to canonical ids for a canonical-resolved render.
                        let mut e = edge.clone();
                        e.src = cs;
                        e.dst = cd;
                        Some(e)
                    } else {
                        None
                    }
                }
                _ => None,
            })
            .collect();
        edges.sort_by_key(|e| e.id.0);
        Ok(edges)
    }

    async fn golden(
        &self,
        tenant: TenantId,
        subject: SubjectRef,
    ) -> Result<Vec<GoldenDatum>, RepoError> {
        let ledger = self.ledger.lock().expect("ledger");
        let same_as = Self::same_as_rows(&ledger, tenant);
        let cmap = canonicalize(&same_as);
        let canon = |p: PersonId| cmap.get(&p).copied().unwrap_or(p);
        let target = canon(subject_person(subject));

        let mut out: Vec<GoldenDatum> = ledger
            .iter()
            .filter(|r| r.tenant == tenant && r.tx_to.is_none() && r.is_current)
            .filter_map(|r| match &r.fact {
                Fact::Datum(d) if canon(subject_person(d.subject)) == target => Some(GoldenDatum {
                    canonical: target,
                    datum: d.clone(),
                }),
                _ => None,
            })
            .collect();
        out.sort_by(|a, b| {
            predicate_of_field(&a.datum.field).cmp(&predicate_of_field(&b.datum.field))
        });
        Ok(out)
    }

    async fn canonical(&self, tenant: TenantId, id: PersonId) -> Result<PersonId, RepoError> {
        let ledger = self.ledger.lock().expect("ledger");
        Ok(Self::canonical_of(&ledger, tenant, id))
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
        let id = AssertionId(self.ids.next_id());
        let same_as = SameAs {
            id,
            tenant,
            left: a,
            right: b,
            deciding_features: features,
            confidence,
            provenance: prov.clone(),
            routing: MergeRouting::AutoMerge,
        };
        let mut ledger = self.ledger.lock().expect("ledger");
        ledger.push(Row {
            assertion_id: id,
            tenant,
            fact: Fact::SameAs(same_as),
            is_current: true,
            tx_from: self.now(),
            tx_to: None,
        });
        Self::rebuild_all(&mut ledger, tenant);
        Ok(id)
    }

    async fn unmerge(
        &self,
        tenant: TenantId,
        merge_assertion: AssertionId,
    ) -> Result<(), RepoError> {
        let mut ledger = self.ledger.lock().expect("ledger");
        let now = self.now();
        let mut found = false;
        for r in ledger.iter_mut() {
            if r.tenant == tenant
                && r.assertion_id == merge_assertion
                && matches!(r.fact, Fact::SameAs(_))
                && r.tx_to.is_none()
            {
                r.tx_to = Some(now);
                r.is_current = false;
                found = true;
            }
        }
        if !found {
            return Err(RepoError::NotFound);
        }
        Self::rebuild_all(&mut ledger, tenant);
        Ok(())
    }

    async fn rebuild_survivorship(
        &self,
        tenant: TenantId,
        subject: SubjectRef,
        predicate: &Predicate,
    ) -> Result<usize, RepoError> {
        let mut ledger = self.ledger.lock().expect("ledger");
        let canon = Self::canonical_of(&ledger, tenant, subject_person(subject));
        // "#rows re-flagged": count the rows whose is_current actually changes (0 when idempotent,
        // 2 on a winner flip). rebuild_datum_slice only touches this slice's rows.
        let before: Vec<bool> = ledger.iter().map(|r| r.is_current).collect();
        Self::rebuild_datum_slice(&mut ledger, tenant, canon, predicate.as_str());
        let flipped = ledger
            .iter()
            .zip(before.iter())
            .filter(|(r, b)| r.is_current != **b)
            .count();
        Ok(flipped)
    }

    async fn as_of(
        &self,
        tenant: TenantId,
        subject: SubjectRef,
        tx_at: Timestamp,
    ) -> Result<Vec<Assertion>, RepoError> {
        let ledger = self.ledger.lock().expect("ledger");
        let mut out: Vec<Assertion> = ledger
            .iter()
            .filter(|r| r.tenant == tenant)
            .filter(|r| r.tx_from <= tx_at && r.tx_to.is_none_or(|to| tx_at < to))
            .filter_map(|r| match &r.fact {
                Fact::Datum(d) if d.subject == subject => Some(Assertion {
                    assertion_id: r.assertion_id,
                    subject: d.subject,
                    predicate: Predicate(predicate_of_field(&d.field)),
                    value: d.value.clone(),
                    polarity: d.polarity,
                    confidence: d.confidence,
                    is_current: r.is_current,
                    tx_from: r.tx_from,
                    tx_to: r.tx_to,
                }),
                _ => None,
            })
            .collect();
        out.sort_by_key(|a| a.assertion_id.0);
        Ok(out)
    }
}

/// The in-memory append-only access log.
#[derive(Default)]
pub struct InMemoryAccessLog {
    entries: Mutex<Vec<(TenantId, AccessEntry)>>,
}

impl InMemoryAccessLog {
    /// A fresh empty log.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl AccessLog for InMemoryAccessLog {
    async fn record(&self, tenant: TenantId, entry: AccessEntry) -> Result<(), RepoError> {
        self.entries.lock().expect("log").push((tenant, entry));
        Ok(())
    }

    async fn query(
        &self,
        tenant: TenantId,
        filter: AccessFilter,
    ) -> Result<Vec<AccessEntry>, RepoError> {
        Ok(self
            .entries
            .lock()
            .expect("log")
            .iter()
            .filter(|(t, _)| *t == tenant)
            .map(|(_, e)| e.clone())
            .filter(|e| filter.actor.as_ref().is_none_or(|a| *a == e.actor))
            .filter(|e| filter.action.is_none_or(|a| a == e.action))
            .collect())
    }
}
