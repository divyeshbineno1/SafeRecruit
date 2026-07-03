//! Request/response DTOs — the ACL between HTTP and the application Commands/Results. Domain types
//! never serialize directly here (except the shared `GraphContract` body, which IS the wire contract).

use std::collections::BTreeMap;

use serde::Deserialize;
use uuid::Uuid;

/// `POST /scans` body. `root` optionally pins a pre-identified candidate node (re-scan / promote);
/// omit it to resolve the candidate LIVE from `name` (discovery → pick → scan). A deployment with
/// no acquisition path wired rejects a root-less request with 400.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct CreateScanRequest {
    /// The candidate name (drives live root resolution; recorded on the scan + `ScanStarted`).
    pub name: String,
    /// The candidate node id to seed the frontier from; omit to resolve from `name`.
    #[serde(default)]
    pub root: Option<Uuid>,
    /// Recursion depth (0 = candidate only).
    #[serde(default)]
    pub depth: u16,
    /// The requested sources (e.g. `["public_web"]`).
    pub sources: Vec<String>,
}

/// `POST /scans` 202 response.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct ScanAccepted {
    /// The persisted scan id.
    pub scan_id: Uuid,
    /// The live SSE stream URL.
    pub events_url: String,
    /// The graph snapshot URL.
    pub graph_url: String,
}

/// `GET /healthz` body — includes the PolicyView the UI reflects (read the ACTIVE profile from the API).
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct Health {
    /// `ok` (liveness always 200) or `degraded` (a component check failed).
    pub status: String,
    /// The active policy profile (lowercase).
    pub profile: String,
    /// Whether associate expansion runs under the active profile.
    pub expansion_allowed: bool,
    /// Whether face-match is allowed under the active profile.
    pub face_match_allowed: bool,
    /// Per-component health (`ok`/`degraded`).
    pub components: BTreeMap<String, String>,
}

/// One row of `GET /scans`.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct ScanSummary {
    /// The scan id.
    pub scan_id: Uuid,
    /// The queried name.
    pub name: String,
    /// `running` or `stopped`.
    pub status: String,
    /// The configured depth.
    pub depth: u16,
    /// When it was created (RFC3339).
    pub created_at: String,
}

/// `GET /scans` body (newest-first).
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct ScanList {
    /// The tenant's scans, newest-first.
    pub scans: Vec<ScanSummary>,
}

/// `GET /scans/{id}/persons/{pid}/report` body.
#[derive(Debug, serde::Serialize, utoipa::ToSchema)]
pub struct ReportView {
    /// The report id.
    pub report_id: Uuid,
    /// The report version.
    pub version: u32,
    /// The rendered report body.
    #[schema(value_type = Object)]
    pub rendered: serde_json::Value,
}

/// `GET /scans/{id}/events` query (the `?after=` reconnect fallback for `Last-Event-ID`).
#[derive(Debug, Deserialize)]
pub struct EventsQuery {
    /// Resume from events with `seq > after`.
    pub after: Option<u64>,
}

/// `GET /scans` query (newest-first keyset paging).
#[derive(Debug, Deserialize)]
pub struct ListQuery {
    /// Return scans strictly older than this id (exclusive cursor).
    pub before: Option<Uuid>,
    /// Max rows (default 50).
    pub limit: Option<u32>,
}
