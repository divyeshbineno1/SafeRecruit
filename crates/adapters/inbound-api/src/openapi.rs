//! The served OpenAPI 3.1 surface (utoipa). Components cover the self-contained request/response
//! DTOs so `openapi-typescript` can generate the P7 client's types. (The graph/events JSON Schemas —
//! which reference domain value objects that cannot derive `schemars` under the domain allowlist —
//! land in a follow-up via adapter-side mirror types + a byte-parity test; the committed graph +
//! SSE-transcript goldens are the interim byte-for-byte contract.)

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

/// The served OpenAPI document as canonical JSON (byte-stable — components serialize in a fixed order).
#[must_use]
pub fn openapi_json() -> serde_json::Value {
    serde_json::to_value(ApiDoc::openapi()).unwrap_or(serde_json::Value::Null)
}

/// GET /openapi.json.
pub async fn get_openapi() -> Json<serde_json::Value> {
    Json(openapi_json())
}
