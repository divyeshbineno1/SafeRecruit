//! The stable, typed API error contract. Handlers translate application/domain errors here (ACL);
//! a raw sqlx/serde error never reaches the wire.

use application::ScanError;
use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

/// A stable error code (snake_case on the wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ApiErrorCode {
    /// Malformed / out-of-range request (400).
    InvalidRequest,
    /// Missing/blank tenant header (400).
    MissingTenant,
    /// Unknown / cross-tenant resource (404 — never an existence leak).
    NotFound,
    /// A dependency was unavailable (503).
    Unavailable,
    /// An unexpected internal failure (500).
    Internal,
}

/// The wire error body.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct ApiError {
    /// The stable code.
    pub code: ApiErrorCode,
    /// A human-readable, non-PII message.
    pub message: String,
    /// The request trace id, when available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
}

impl ApiError {
    fn of(code: ApiErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            trace_id: None,
        }
    }
    /// 400 invalid request.
    pub fn invalid_request(m: impl Into<String>) -> Self {
        Self::of(ApiErrorCode::InvalidRequest, m)
    }
    /// 400 missing tenant.
    #[must_use]
    pub fn missing_tenant() -> Self {
        Self::of(
            ApiErrorCode::MissingTenant,
            "the X-Tenant-Id header is required",
        )
    }
    /// 404 not found (also cross-tenant — no existence disclosure).
    pub fn not_found(m: impl Into<String>) -> Self {
        Self::of(ApiErrorCode::NotFound, m)
    }
    /// 503 unavailable.
    pub fn unavailable(m: impl Into<String>) -> Self {
        Self::of(ApiErrorCode::Unavailable, m)
    }
    /// 500 internal.
    pub fn internal(m: impl Into<String>) -> Self {
        Self::of(ApiErrorCode::Internal, m)
    }

    fn status(&self) -> StatusCode {
        match self.code {
            ApiErrorCode::InvalidRequest | ApiErrorCode::MissingTenant => StatusCode::BAD_REQUEST,
            ApiErrorCode::NotFound => StatusCode::NOT_FOUND,
            ApiErrorCode::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            ApiErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status(), Json(self)).into_response()
    }
}

impl From<ScanError> for ApiError {
    fn from(e: ScanError) -> Self {
        match &e {
            ScanError::Invalid(m) => ApiError::invalid_request(m.clone()),
            ScanError::NotFound => ApiError::not_found("scan not found"),
            ScanError::Repo(_) | ScanError::Events(_) => ApiError::unavailable(e.to_string()),
            ScanError::Frontier(_) => ApiError::internal(e.to_string()),
            _ => ApiError::internal("unexpected error"),
        }
    }
}
