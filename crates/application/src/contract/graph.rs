//! The SHARED, pure graph-contract renderer — the CLI/API parity mechanism. Both
//! `GET /scans/{id}/graph` and `cli scan --format json` hydrate a [`GraphView`] from the repos and
//! call [`render_graph_contract`], so `serde_json::to_vec` of the result is byte-identical across
//! both adapters and ONE insta golden covers both. Pure + byte-stable: every collection is a sorted
//! `Vec` (never `std::HashMap`), provenance + confidence ride on every datum/edge (the recording
//! seam), byte-offset spans pass through untouched, and drawn-but-unexpanded neighbours carry an
//! explicit `boundary` flag — absence is never a silent empty.

use domain::{
    Confidence, DatumValue, Edge, Field, PersonId, Provenance, ReportId, SCHEMA_VERSION, ScanId,
    ScanStopReason, SourceSpan,
};

use crate::ports::person_graph::GoldenDatum;

/// A reference to a persisted rendered report (the green-ring signal on a node).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReportRef {
    /// The persisted report id.
    pub report_id: ReportId,
    /// The report version.
    pub version: u32,
}

/// The hydrated inputs the application assembles from the repos, before pure projection. Holds
/// domain types; [`render_graph_contract`] maps it to the byte-stable wire [`GraphContract`].
#[derive(Clone, Debug)]
pub struct GraphView {
    /// The scan session.
    pub scan_id: ScanId,
    /// The (canonical) root.
    pub root: PersonId,
    /// The terminal reason, if the scan has stopped (surfaced non-silently in the body).
    pub stopped: Option<ScanStopReason>,
    /// The nodes (any order; the renderer sorts).
    pub nodes: Vec<GraphViewNode>,
    /// The edges among the nodes (any order; the renderer sorts + projects).
    pub edges: Vec<Edge>,
}

/// One hydrated node: its ids, depth/boundary, display, golden datums, and report ref (if any).
#[derive(Clone, Debug)]
pub struct GraphViewNode {
    /// The node id (as discovered).
    pub person_id: PersonId,
    /// Its canonical id.
    pub canonical_id: PersonId,
    /// Its BFS depth from the root.
    pub depth: u16,
    /// Drawn-but-unexpanded (depth-capped / policy-gated).
    pub boundary: bool,
    /// The golden display name, if any.
    pub display: Option<String>,
    /// The person's current golden datums.
    pub golden: Vec<GoldenDatum>,
    /// The persisted report ref (green ring), if a report exists.
    pub report: Option<ReportRef>,
}

/// The byte-stable wire graph contract (the canonical scan-graph JSON; P7's `GraphContract`).
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GraphContract {
    /// The shared graph-contract schema version (`domain::SCHEMA_VERSION`).
    pub schema_version: u16,
    /// The scan session.
    pub scan_id: ScanId,
    /// The (canonical) root.
    pub root: PersonId,
    /// Nodes, sorted by `person_id`.
    pub nodes: Vec<NodeContract>,
    /// Edges, sorted by `(from, to, id)`.
    pub edges: Vec<EdgeContract>,
    /// The terminal reason, if any (never a silent absence — `None` means still running).
    pub stopped: Option<ScanStopReason>,
}

/// A node on the wire.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct NodeContract {
    /// The node id.
    pub person_id: PersonId,
    /// Its canonical id.
    pub canonical_id: PersonId,
    /// Its depth from the root.
    pub depth: u16,
    /// Drawn-but-unexpanded.
    pub boundary: bool,
    /// The golden display name, if any.
    pub display: Option<String>,
    /// The report ref (green ring), if a report exists.
    pub report: Option<ReportRef>,
    /// The node's golden datums (provenance + confidence on each), sorted.
    pub data: Vec<DatumContract>,
}

/// A single datum on the wire — the recording seam: provenance + confidence always present.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DatumContract {
    /// The attribute name.
    pub field: String,
    /// The value (possibly `unavailable` — absence is explicit, never a silent empty).
    pub value: DatumValue,
    /// Recording seam.
    pub confidence: Confidence,
    /// Recording seam.
    pub provenance: Provenance,
    /// The byte-offset source span (passed through UNCHANGED — never re-indexed into chars).
    pub source_span: Option<SourceSpan>,
}

/// An edge on the wire — provenance + confidence always present.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EdgeContract {
    /// The edge id.
    pub id: domain::EdgeId,
    /// The source endpoint.
    pub from: PersonId,
    /// The target endpoint.
    pub to: PersonId,
    /// The relation kind.
    pub relation: domain::Relation,
    /// Directed vs undirected.
    pub directed: bool,
    /// Recording seam.
    pub confidence: Confidence,
    /// Recording seam.
    pub provenance: Provenance,
}

/// The attribute name for a field (mirrors the SQL `predicate`).
fn field_str(f: &Field) -> String {
    match f {
        Field::Name => "name".to_string(),
        Field::Handle => "handle".to_string(),
        Field::Employer => "employer".to_string(),
        Field::University => "university".to_string(),
        Field::Skill => "skill".to_string(),
        Field::Title => "title".to_string(),
        Field::Location => "location".to_string(),
        Field::Bio => "bio".to_string(),
        Field::Reference => "reference".to_string(),
        Field::Other(s) => s.to_string(),
    }
}

/// Project a person's golden datums into sorted, byte-stable [`DatumContract`]s (provenance +
/// confidence on each). PURE. Shared by the graph renderer and the report renderer so a node's
/// `data` and its rendered report agree byte-for-byte. Sort key: `(field, value)` — plan-independent.
#[must_use]
pub fn project_datums(golden: &[GoldenDatum]) -> Vec<DatumContract> {
    let mut data: Vec<DatumContract> = golden
        .iter()
        .map(|gd| DatumContract {
            field: field_str(&gd.datum.field),
            value: gd.datum.value.clone(),
            confidence: gd.datum.confidence,
            provenance: gd.datum.provenance.clone(),
            source_span: gd.datum.source_span.clone(),
        })
        .collect();
    data.sort_by(|a, b| {
        a.field
            .cmp(&b.field)
            .then_with(|| datum_value_key(&a.value).cmp(&datum_value_key(&b.value)))
    });
    data
}

/// Project a hydrated [`GraphView`] into the byte-stable wire [`GraphContract`]. PURE + total.
#[must_use]
pub fn render_graph_contract(view: &GraphView) -> GraphContract {
    let mut nodes: Vec<NodeContract> = view
        .nodes
        .iter()
        .map(|n| NodeContract {
            person_id: n.person_id,
            canonical_id: n.canonical_id,
            depth: n.depth,
            boundary: n.boundary,
            display: n.display.clone(),
            report: n.report.clone(),
            data: project_datums(&n.golden),
        })
        .collect();
    nodes.sort_by(|a, b| a.person_id.cmp(&b.person_id));

    let mut edges: Vec<EdgeContract> = view
        .edges
        .iter()
        .map(|e| EdgeContract {
            id: e.id,
            from: e.src,
            to: e.dst,
            relation: e.relation.clone(),
            directed: e.directed,
            confidence: e.confidence,
            provenance: e.provenance.clone(),
        })
        .collect();
    edges.sort_by(|a, b| {
        a.from
            .cmp(&b.from)
            .then_with(|| a.to.cmp(&b.to))
            .then_with(|| a.id.0.cmp(&b.id.0))
    });

    GraphContract {
        schema_version: SCHEMA_VERSION,
        scan_id: view.scan_id,
        root: view.root,
        nodes,
        edges,
        stopped: view.stopped.clone(),
    }
}

/// A stable sort key over a datum value (for byte-stable within-field ordering).
fn datum_value_key(v: &DatumValue) -> String {
    match v {
        DatumValue::Text(t) => t.clone(),
        DatumValue::Normalized { raw, .. } => raw.clone(),
        DatumValue::Unavailable(_) => String::new(),
    }
}
