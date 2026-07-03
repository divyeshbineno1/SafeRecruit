//! The served JSON-Schema contract docs (`/schema/events.json` + `/schema/graph.json`) — the
//! machine-readable wire contract P7 GENERATES its SSE Zod + graph types from (consumes-item 136d).
//!
//! The domain value objects cannot derive `schemars` (the domain dep allowlist is closed), so this
//! module holds adapter-side MIRROR types in [`wire`]: same field names, same serde attributes, and
//! variant idents IDENTICAL to the domain's so every serde rename rule produces identical strings by
//! construction. The mirrors are locked to the domain wire form by a byte-parity test
//! (`tests/schema_parity.rs`): every domain value must deserialize into its mirror and re-serialize
//! byte-identically, so any domain wire change breaks the test (and the schema goldens) instead of
//! drifting silently. The schemas themselves are golden-locked and emitted into `web/` by
//! `cargo xtask gen-openapi`.
//!
//! Two ACCEPTED loosenesses (safe direction — the schema accepts everything the server emits):
//! 1. `Option` fields the server always emits as explicit `null` (`http_status` on
//!    SourceUnavailable, `display`/`report`/`source_span`/`stopped` on the graph) are not listed in
//!    `required`, so generated clients type them `field?: T | null`. Every server payload still
//!    parses; the byte contract itself is pinned by the committed scan goldens.
//! 2. The byte-parity round-trip cannot see a `skip_serializing_if` optional that stays `None` on
//!    BOTH sides — the parity corpus therefore always includes a fully-populated `Provenance`, and
//!    any NEW domain field changes the committed scan goldens, which is where such a drift lands.

use axum::Json;
use schemars::schema_for;

/// The wire-mirror types. NEVER used for request handling — they exist only to generate the served
/// JSON Schemas and to round-trip in the parity test. Field/variant docs live on the domain types.
pub mod wire {
    #![allow(missing_docs)]

    use schemars::JsonSchema;
    use serde::{Deserialize, Serialize};
    use uuid::Uuid;

    /// An RFC3339 timestamp on the wire (`domain::Timestamp` serializes via `time::serde::rfc3339`).
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(transparent)]
    pub struct Rfc3339(pub String);

    impl JsonSchema for Rfc3339 {
        fn schema_name() -> String {
            "Rfc3339".to_string()
        }
        fn json_schema(
            generator: &mut schemars::r#gen::SchemaGenerator,
        ) -> schemars::schema::Schema {
            let mut schema: schemars::schema::SchemaObject =
                <String>::json_schema(generator).into();
            schema.format = Some("date-time".to_string());
            schema.into()
        }
    }

    /// Mirror of `domain::PolicyProfile` (lowercase on the wire).
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "lowercase")]
    pub enum PolicyProfile {
        Dev,
        Compliant,
        Prod,
    }

    /// Mirror of `domain::MergeRouting`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    pub enum MergeRouting {
        AutoMerge,
        ReviewRequired,
        NoMerge,
    }

    /// Mirror of `domain::NeighborRef`.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct NeighborRef {
        pub person_id: Uuid,
        pub canonical_id: Uuid,
        pub boundary: bool,
    }

    /// Mirror of `domain::ScanStopReason` — the exhaustive, non-silent terminal union. `kind`-tagged
    /// (NOT `type`), snake_case fields; `http_status` serializes as an explicit `null` when absent
    /// (no skip on the domain field).
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(tag = "kind")]
    pub enum ScanStopReason {
        Completed,
        DepthReached {
            depth: u16,
        },
        BudgetExhausted {
            spent: u32,
            budget: u32,
        },
        PolicyGated {
            rail: String,
            profile: PolicyProfile,
            detail: String,
        },
        SourceUnavailable {
            source: String,
            http_status: Option<u16>,
            note: String,
        },
        Error {
            code: String,
        },
    }

    /// Mirror of `domain::ScanEvent` — the SSE `data:` payload union. `kind`-tagged, PascalCase
    /// variant tags, snake_case fields, uniform `occurred_at` on every variant.
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
    #[serde(tag = "kind")]
    pub enum ScanEvent {
        ScanStarted {
            scan_id: Uuid,
            tenant_id: Uuid,
            name: String,
            depth: u16,
            sources: Vec<String>,
            profile: PolicyProfile,
            occurred_at: Rfc3339,
        },
        NodeExpanded {
            scan_id: Uuid,
            person_id: Uuid,
            canonical_id: Uuid,
            depth: u16,
            neighbors: Vec<NeighborRef>,
            discovered_neighbors: u32,
            budget_spent: u32,
            budget_total: u32,
            occurred_at: Rfc3339,
        },
        PersonResolved {
            scan_id: Uuid,
            person_id: Uuid,
            canonical_id: Uuid,
            #[schemars(range(min = 0.0, max = 1.0))]
            confidence: f64,
            via: MergeRouting,
            merged_from: Vec<Uuid>,
            occurred_at: Rfc3339,
        },
        ReportReady {
            scan_id: Uuid,
            person_id: Uuid,
            report_id: Uuid,
            version: u32,
            occurred_at: Rfc3339,
        },
        ScanStopped {
            scan_id: Uuid,
            reason: ScanStopReason,
            expanded_count: u32,
            depth_reached: u16,
            occurred_at: Rfc3339,
        },
    }

    /// Mirror of `domain::UnavailableReason`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    pub enum UnavailableReason {
        SourceBlocked,
        RateLimited,
        Timeout,
        ContentFilter,
        NotFound,
        ConsentMissing,
    }

    /// Mirror of `domain::DatumValue` (externally tagged; `unavailable` is a first-class variant —
    /// absence is explicit, never a silent empty).
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    pub enum DatumValue {
        Text(String),
        Normalized { raw: String, normalized: String },
        Unavailable(UnavailableReason),
    }

    /// Mirror of `domain::CaptureMethod`.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    pub enum CaptureMethod {
        ConsentedOAuth,
        PublicWebFetch,
        BrowserRender,
        LicensedProvider,
        Manual,
        Derived,
    }

    /// Mirror of `domain::Extractor`.
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct Extractor {
        pub name: String,
        pub version: u32,
    }

    /// Mirror of `domain::Provenance` — the recording seam on every datum/edge. The four P3
    /// acquisition fields are `skip_serializing_if` on the domain type, mirrored here.
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
    pub struct Provenance {
        pub source_id: String,
        pub source_url: String,
        pub source_authority: u8,
        pub captured_at: Rfc3339,
        pub method: CaptureMethod,
        pub extractor: Extractor,
        #[schemars(range(min = 0.0, max = 1.0))]
        pub confidence: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub raw_sha256: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub final_url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub http_status: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub content_type: Option<String>,
    }

    /// Mirror of `domain::SourceSpan` (byte offsets into the captured full text — never re-indexed).
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct SourceSpan {
        pub start: u64,
        pub end: u64,
        pub quote: String,
    }

    /// Mirror of `domain::Relation` (unit variants as plain strings; `other` as an object).
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    pub enum Relation {
        Tagged,
        Mentioned,
        AppearsWith,
        Follows,
        Employs,
        StudiedWith,
        SameAs,
        Other(String),
    }

    /// Mirror of `application::contract::graph::ReportRef` (the green-ring signal).
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
    pub struct ReportRef {
        pub report_id: Uuid,
        pub version: u32,
    }

    /// Mirror of `application::contract::graph::DatumContract`.
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
    pub struct DatumContract {
        pub field: String,
        pub value: DatumValue,
        #[schemars(range(min = 0.0, max = 1.0))]
        pub confidence: f64,
        pub provenance: Provenance,
        pub source_span: Option<SourceSpan>,
    }

    /// Mirror of `application::contract::graph::NodeContract`.
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
    pub struct NodeContract {
        pub person_id: Uuid,
        pub canonical_id: Uuid,
        pub depth: u16,
        pub boundary: bool,
        pub display: Option<String>,
        pub report: Option<ReportRef>,
        pub data: Vec<DatumContract>,
    }

    /// Mirror of `application::contract::graph::EdgeContract`.
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
    pub struct EdgeContract {
        pub id: Uuid,
        pub from: Uuid,
        pub to: Uuid,
        pub relation: Relation,
        pub directed: bool,
        #[schemars(range(min = 0.0, max = 1.0))]
        pub confidence: f64,
        pub provenance: Provenance,
    }

    /// Mirror of `application::contract::graph::GraphContract` — the byte-stable body of
    /// `GET /scans/{id}/graph` and `cli scan --format json` (the parity contract).
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
    pub struct GraphContract {
        pub schema_version: u16,
        pub scan_id: Uuid,
        pub root: Uuid,
        pub nodes: Vec<NodeContract>,
        pub edges: Vec<EdgeContract>,
        pub stopped: Option<ScanStopReason>,
    }
}

/// The `/schema/events.json` document: the `ScanEvent` union (with `ScanStopReason` et al. in
/// `definitions`). Byte-stable: schemars maps are ordered, `serde_json` objects are `BTreeMap`s.
#[must_use]
pub fn events_schema_json() -> serde_json::Value {
    serde_json::to_value(schema_for!(wire::ScanEvent)).unwrap_or(serde_json::Value::Null)
}

/// The `/schema/graph.json` document: the `GraphContract` schema.
#[must_use]
pub fn graph_schema_json() -> serde_json::Value {
    serde_json::to_value(schema_for!(wire::GraphContract)).unwrap_or(serde_json::Value::Null)
}

/// GET /schema/events.json — the contract P7 generates its SSE Zod from.
#[utoipa::path(
    get,
    path = "/schema/events.json",
    responses((status = 200, description = "JSON Schema (draft-07) of the SSE `data:` payload union (ScanEvent, kind-tagged); drift-checked against web/src/lib/api/events.schema.json", content_type = "application/json"))
)]
pub async fn get_events_schema() -> Json<serde_json::Value> {
    Json(events_schema_json())
}

/// GET /schema/graph.json — the contract P7 generates its graph types from.
#[utoipa::path(
    get,
    path = "/schema/graph.json",
    responses((status = 200, description = "JSON Schema (draft-07) of the GraphContract body of GET /scans/{id}/graph; drift-checked against web/src/lib/api/graph.schema.json", content_type = "application/json"))
)]
pub async fn get_graph_schema() -> Json<serde_json::Value> {
    Json(graph_schema_json())
}
