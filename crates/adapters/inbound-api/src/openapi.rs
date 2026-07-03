//! The served OpenAPI 3.1 surface (utoipa): every route is a `#[utoipa::path]` operation, so the
//! generated TS client covers the real path surface, not just component schemas. The graph/events
//! bodies reference domain value objects that cannot derive `ToSchema` under the domain allowlist —
//! their full JSON Schemas are served at `/schema/graph.json` + `/schema/events.json` (adapter-side
//! mirrors, byte-parity-locked; see `schema.rs`) and the operations point at them.

use axum::Json;
use utoipa::OpenApi;

use crate::dto::{CreateScanRequest, Health, ReportView, ScanAccepted, ScanList, ScanSummary};
use crate::error::{ApiError, ApiErrorCode};

/// The OpenAPI document.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "SafeRecruit API",
        version = "0.1.0",
        description = "Headless OSINT/background-report API. The SSE event stream is the single source of truth the UI reflects."
    ),
    paths(
        crate::handlers::get_healthz,
        crate::handlers::post_scans,
        crate::handlers::list_scans,
        crate::handlers::get_graph,
        crate::handlers::get_events,
        crate::handlers::get_report,
        get_openapi,
        crate::schema::get_graph_schema,
        crate::schema::get_events_schema,
    ),
    components(schemas(
        CreateScanRequest,
        ScanAccepted,
        Health,
        ScanList,
        ScanSummary,
        ReportView,
        ApiError,
        ApiErrorCode
    ))
)]
pub struct ApiDoc;

/// The served OpenAPI document as canonical JSON (byte-stable — serialized maps are ordered).
#[must_use]
pub fn openapi_json() -> serde_json::Value {
    serde_json::to_value(ApiDoc::openapi()).unwrap_or(serde_json::Value::Null)
}

/// GET /openapi.json.
#[utoipa::path(
    get,
    path = "/openapi.json",
    responses((status = 200, description = "This OpenAPI document (drift-checked against web/src/lib/api/openapi.json)", content_type = "application/json"))
)]
pub async fn get_openapi() -> Json<serde_json::Value> {
    Json(openapi_json())
}
