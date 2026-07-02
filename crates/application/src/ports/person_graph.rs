//! The `PersonGraphRepo` port — the durable, tenant-scoped, bitemporal person-graph. Both the
//! Postgres adapter (P2 slice B) and the in-memory reference store implement it and are proven
//! interchangeable by one shared contract suite. Every method takes `TenantId` first (never trusts
//! a tenant id embedded in a payload).

use async_trait::async_trait;

use domain::{
    AssertionId, Confidence, Datum, DatumValue, DecidingFeatures, Depth, Edge, Neighbor, Person,
    PersonId, Polarity, Provenance, SubjectRef, TenantId, Timestamp,
};

use crate::error::RepoError;

/// An attribute/relation name (SQL `predicate`), e.g. "employer", "handle", "tagged".
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub struct Predicate(pub String);

impl Predicate {
    /// Borrow the underlying name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A canonical-resolved current (golden) datum.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct GoldenDatum {
    /// The canonical person this datum resolves to (== subject for an unmerged person/identity).
    pub canonical: PersonId,
    /// The winning datum (the survivorship winner for its `(canonical, predicate)` slice).
    pub datum: Datum,
}

/// A node in a neighborhood traversal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub struct NeighborNode {
    /// The canonical person id.
    pub person: PersonId,
    /// Its minimum BFS depth from the root.
    pub depth: u16,
    /// Drawn-but-unexpanded: reached at the depth cap with further outbound golden edges. Surfaced
    /// explicitly — never silently truncated.
    pub boundary: bool,
}

/// The result of `neighbors`: the root plus the canonical-deduped nodes (deterministically ordered).
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Neighborhood {
    /// The (canonical) root the traversal started from.
    pub root: PersonId,
    /// Discovered nodes, sorted by `(depth, person)` for stable snapshots.
    pub nodes: Vec<NeighborNode>,
}

/// A single stored belief (a row of the bitemporal ledger), surfaced by `as_of` for time-travel.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Assertion {
    /// The physical belief id (UUIDv7 per belief; the initial belief == the domain `DatumId`/`EdgeId`).
    pub assertion_id: AssertionId,
    /// What it is about.
    pub subject: SubjectRef,
    /// Which attribute.
    pub predicate: Predicate,
    /// The value (possibly `Unavailable`).
    pub value: DatumValue,
    /// Asserted / negated / uncertain.
    pub polarity: Polarity,
    /// Recording seam.
    pub confidence: Confidence,
    /// Whether this belief is the current golden.
    pub is_current: bool,
    /// Belief-time start (bound from the injected `Clock`).
    pub tx_from: Timestamp,
    /// Belief-time end (`None` == infinity == still believed).
    pub tx_to: Option<Timestamp>,
}

/// The durable person-graph repository (bitemporal, canonical-resolved, tenant-isolated).
#[async_trait]
pub trait PersonGraphRepo: Send + Sync {
    /// Register/refresh a person; returns its id. Provenance is a mandatory recording seam.
    async fn upsert_person(
        &self,
        tenant: TenantId,
        person: &Person,
        prov: &Provenance,
    ) -> Result<PersonId, RepoError>;

    /// Append a datum belief; returns the assertion id (== the datum's id for the initial belief).
    /// Recomputes survivorship for the affected `(canonical, predicate)` slice.
    async fn upsert_datum(&self, tenant: TenantId, datum: &Datum)
    -> Result<AssertionId, RepoError>;

    /// Append an edge belief (edge id is deterministic across re-assertions).
    async fn add_edge(&self, tenant: TenantId, edge: &Edge) -> Result<AssertionId, RepoError>;

    /// BFS neighborhood to `depth`, canonical-resolved, cycle-guarded, with boundary flags. Never
    /// silently truncates.
    async fn neighbors(
        &self,
        tenant: TenantId,
        of: PersonId,
        depth: Depth,
    ) -> Result<Neighborhood, RepoError>;

    /// The immediate outbound associates of `node` for the scan frontier pump — one hop, canonical-
    /// resolved, each carrying the reaching edge id (`via`) + edge confidence (which the frontier
    /// needs for ordering). Distinct from `neighbors`, which returns a MULTI-hop, boundary-flagged
    /// `Neighborhood` for RENDERING. Deterministically ordered by `(edge_confidence desc, node)`
    /// (order is not load-bearing — the frontier re-sorts — but stable for tests).
    async fn expansion_neighbors(
        &self,
        tenant: TenantId,
        node: PersonId,
    ) -> Result<Vec<Neighbor>, RepoError>;

    /// The current-golden edges whose BOTH (canonical) endpoints are in `nodes` — the full edges
    /// (relation + provenance + confidence) the graph contract renders. Endpoints are rewritten to
    /// their canonical ids. Deterministically ordered by edge id.
    async fn edges_among(
        &self,
        tenant: TenantId,
        nodes: &[PersonId],
    ) -> Result<Vec<Edge>, RepoError>;

    /// Current golden values for a subject (resolved across its canonical component).
    async fn golden(
        &self,
        tenant: TenantId,
        subject: SubjectRef,
    ) -> Result<Vec<GoldenDatum>, RepoError>;

    /// The canonical representative of `id` (lowest UUIDv7 in its `same_as` component).
    async fn canonical(&self, tenant: TenantId, id: PersonId) -> Result<PersonId, RepoError>;

    /// Persist an already-decided merge (`route()` applied the no-name-only-auto policy upstream);
    /// returns the `same_as` assertion id.
    async fn merge(
        &self,
        tenant: TenantId,
        a: PersonId,
        b: PersonId,
        features: DecidingFeatures,
        confidence: Confidence,
        prov: &Provenance,
    ) -> Result<AssertionId, RepoError>;

    /// Reverse a merge by closing the `same_as` assertion's belief-time; recomputes survivorship.
    async fn unmerge(
        &self,
        tenant: TenantId,
        merge_assertion: AssertionId,
    ) -> Result<(), RepoError>;

    /// Recompute `is_current` for a `(subject, predicate)` slice using the P1 survivorship order.
    /// Idempotent; returns the number of rows re-flagged.
    async fn rebuild_survivorship(
        &self,
        tenant: TenantId,
        subject: SubjectRef,
        predicate: &Predicate,
    ) -> Result<usize, RepoError>;

    /// Transaction-time travel: the beliefs current as-of `tx_at`.
    async fn as_of(
        &self,
        tenant: TenantId,
        subject: SubjectRef,
        tx_at: Timestamp,
    ) -> Result<Vec<Assertion>, RepoError>;
}
