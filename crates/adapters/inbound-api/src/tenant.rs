//! The tenant extractor — `X-Tenant-Id` -> `TenantId` in every handler. Missing/blank/malformed ->
//! 400 (before any handler body runs). Every downstream repo call is tenant-scoped; a cross-tenant
//! resource returns 404 (no existence disclosure).

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use domain::TenantId;
use uuid::Uuid;

use crate::error::ApiError;

/// The tenant header name.
pub const TENANT_HEADER: &str = "x-tenant-id";

/// A validated tenant context extracted from the request headers.
pub struct Tenant(pub TenantId);

impl<S: Send + Sync> FromRequestParts<S> for Tenant {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, ApiError> {
        let raw = parts
            .headers
            .get(TENANT_HEADER)
            .ok_or_else(ApiError::missing_tenant)?
            .to_str()
            .map_err(|_| ApiError::missing_tenant())?
            .trim();
        if raw.is_empty() {
            return Err(ApiError::missing_tenant());
        }
        let uuid = Uuid::parse_str(raw)
            .map_err(|_| ApiError::invalid_request("X-Tenant-Id must be a UUID"))?;
        Ok(Tenant(TenantId(uuid)))
    }
}
