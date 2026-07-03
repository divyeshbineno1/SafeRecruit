//! The route handlers — thin ACL: extract -> validate -> build a Command -> call an application
//! service -> map the typed Result to a response. ZERO business logic (no frontier/policy decisions
//! here; those live in ScanService/PolicyGate). Enforced by the xtask handler-purity arch-check.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::time::Duration;

use application::{Actor, ListScansQuery, ScanCommand, ScanStatus};
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::header::LOCATION;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use axum::response::sse::{Event, KeepAlive, Sse};
use domain::{Depth, PersonId, PolicyProfile, ScanBudget, ScanId, SourceId, TenantId, Timestamp};
use futures::StreamExt;
use uuid::Uuid;

use crate::dto::{
    CreateScanRequest, EventsQuery, Health, ListQuery, ReportView, ScanAccepted, ScanList,
    ScanSummary,
};
use crate::error::ApiError;
use crate::sse::encode;
use crate::state::AppState;
use crate::tenant::Tenant;

/// The snapshot-watermark response header (P7's `snapshotAtEventId` resume cursor).
pub const SNAPSHOT_HEADER: &str = "x-snapshot-seq";
const DEFAULT_BUDGET: u32 = 500;

fn profile_str(p: PolicyProfile) -> String {
    match p {
        PolicyProfile::Dev => "dev",
        PolicyProfile::Compliant => "compliant",
        PolicyProfile::Prod => "prod",
    }
    .to_string()
}

fn status_str(s: ScanStatus) -> String {
    match s {
        ScanStatus::Running => "running",
        ScanStatus::Stopped => "stopped",
    }
    .to_string()
}

/// RFC3339 string for a domain Timestamp (via its own serde form — no `time` dep needed).
fn fmt_ts(ts: Timestamp) -> String {
    serde_json::to_value(ts)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn snapshot_headers(seq: u64) -> HeaderMap {
    let mut h = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&seq.to_string()) {
        h.insert(HeaderName::from_static(SNAPSHOT_HEADER), v);
    }
    h
}

/// GET /healthz — liveness is ALWAYS 200; the body reports profile + component checks (a DB ping
/// failure is `degraded`, not a liveness failure).
#[utoipa::path(
    get,
    path = "/healthz",
    responses((
        status = 200,
        description = "Liveness (always 200) + the PolicyView the UI reflects; component failures surface as `degraded` in the body",
        body = Health
    ))
)]
pub async fn get_healthz(State(app): State<AppState>) -> (StatusCode, Json<Health>) {
    let db_ok = app.scans.ping(TenantId(Uuid::nil())).await.is_ok();
    let mut components = BTreeMap::new();
    components.insert(
        "database".to_string(),
        if db_ok { "ok" } else { "degraded" }.to_string(),
    );
    let body = Health {
        status: if db_ok { "ok" } else { "degraded" }.to_string(),
        profile: profile_str(app.scans.profile()),
        expansion_allowed: app.scans.expansion_allowed(),
        face_match_allowed: app.scans.face_match_allowed(),
        components,
    };
    (StatusCode::OK, Json(body))
}

/// POST /scans — validate, persist Running, spawn run() on the runtime (decoupled from subscribers),
/// return 202 + a Location to the SSE stream.
#[utoipa::path(
    post,
    path = "/scans",
    request_body = CreateScanRequest,
    params(("X-Tenant-Id" = String, Header, description = "Owning tenant id (uuid); missing/blank -> 400")),
    responses(
        (status = 202, description = "Scan accepted; `Location` points at the SSE stream", body = ScanAccepted),
        (status = 400, description = "Invalid request / missing tenant", body = ApiError)
    )
)]
pub async fn post_scans(
    State(app): State<AppState>,
    Tenant(tenant): Tenant,
    Json(req): Json<CreateScanRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let sources = req
        .sources
        .iter()
        .map(SourceId::new)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| ApiError::invalid_request("a source id must be non-empty"))?;
    let cmd = ScanCommand {
        tenant,
        root: req.root.map(PersonId),
        name: req.name,
        depth: Depth(req.depth),
        budget: ScanBudget(DEFAULT_BUDGET),
        sources,
        actor: Actor::new("api"),
    };
    let scan_id = app.scans.start(&cmd).await?;

    // Spawn the orchestration; a client disconnect never aborts it (start/run decoupled).
    let svc = app.scans.clone();
    tokio::spawn(async move {
        let _ = svc.run(scan_id, &cmd).await;
    });

    let body = ScanAccepted {
        scan_id: scan_id.0,
        events_url: format!("/scans/{}/events", scan_id.0),
        graph_url: format!("/scans/{}/graph", scan_id.0),
    };
    let location =
        HeaderValue::from_str(&body.events_url).map_err(|_| ApiError::internal("bad location"))?;
    Ok((StatusCode::ACCEPTED, [(LOCATION, location)], Json(body)))
}

/// GET /scans/{id}/graph — the shared graph-contract body + the X-Snapshot-Seq header. 404 on
/// unknown/cross-tenant (via the service's tenant-scoped read).
#[utoipa::path(
    get,
    path = "/scans/{id}/graph",
    params(
        ("id" = Uuid, Path, description = "Scan id"),
        ("X-Tenant-Id" = String, Header, description = "Owning tenant id (uuid); cross-tenant -> 404")
    ),
    responses(
        (status = 200, description = "The byte-stable GraphContract (schema: /schema/graph.json; byte-parity with `cli scan --format json`). The `X-Snapshot-Seq` response header carries the SSE resume cursor.", content_type = "application/json"),
        (status = 404, description = "Unknown scan or cross-tenant", body = ApiError)
    )
)]
pub async fn get_graph(
    State(app): State<AppState>,
    Tenant(tenant): Tenant,
    Path(id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let (contract, seq) = app
        .scans
        .graph(tenant, ScanId(id), &Actor::new("api"))
        .await?;
    Ok((snapshot_headers(seq), Json(contract)))
}

/// GET /scans/{id}/events — the SSE stream. Tenant-scoped (the event bus is tenant-blind, so a
/// cross-tenant subscribe would leak — verify ownership first -> 404). Resume from Last-Event-ID or
/// ?after=. Keep-alive comments hold idle streams open.
#[utoipa::path(
    get,
    path = "/scans/{id}/events",
    params(
        ("id" = Uuid, Path, description = "Scan id"),
        ("X-Tenant-Id" = String, Header, description = "Owning tenant id (uuid); cross-tenant -> 404"),
        ("Last-Event-ID" = Option<u64>, Header, description = "Resume after this event seq (exact, loss-free)"),
        ("after" = Option<u64>, Query, description = "Fallback resume cursor when Last-Event-ID cannot be set")
    ),
    responses(
        (status = 200, description = "`text/event-stream` of ScanEvents (`id:` = seq, `event:` = kind, `data:` schema: /schema/events.json); replays history then tails live and ends after the terminal ScanStopped", content_type = "text/event-stream"),
        (status = 404, description = "Unknown scan or cross-tenant", body = ApiError)
    )
)]
pub async fn get_events(
    State(app): State<AppState>,
    Tenant(tenant): Tenant,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Query(q): Query<EventsQuery>,
) -> Result<Sse<impl futures::Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let scan_id = ScanId(id);
    if !app.scans.owns_scan(tenant, scan_id).await? {
        return Err(ApiError::not_found("scan not found"));
    }
    let after = last_event_id(&headers).or(q.after);
    let stream = app.events.subscribe(scan_id, after).map(|item| {
        Ok::<_, Infallible>(match item {
            Ok(seq) => encode(seq),
            Err(_) => Event::default().comment("event-bus-error"),
        })
    });
    Ok(Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(app.keepalive_secs))
            .text("ka"),
    ))
}

/// GET /scans — the tenant's scans, newest-first (keyset paging).
#[utoipa::path(
    get,
    path = "/scans",
    params(
        ("X-Tenant-Id" = String, Header, description = "Owning tenant id (uuid)"),
        ("before" = Option<Uuid>, Query, description = "Exclusive keyset cursor: rows strictly older than this scan id"),
        ("limit" = Option<u32>, Query, description = "Max rows (default 50)")
    ),
    responses((status = 200, description = "The tenant's scans, newest-first", body = ScanList))
)]
pub async fn list_scans(
    State(app): State<AppState>,
    Tenant(tenant): Tenant,
    Query(q): Query<ListQuery>,
) -> Result<Json<ScanList>, ApiError> {
    let query = ListScansQuery {
        before: q.before.map(ScanId),
        limit: q.limit.unwrap_or(50),
    };
    let recs = app.scans.list(tenant, query).await?;
    let scans = recs
        .into_iter()
        .map(|r| ScanSummary {
            scan_id: r.id.0,
            name: r.name,
            status: status_str(r.status),
            depth: r.depth.0,
            created_at: fmt_ts(r.created_at),
        })
        .collect();
    Ok(Json(ScanList { scans }))
}

/// GET /scans/{id}/persons/{pid}/report — the versioned rendered report + X-Snapshot-Seq. 404 on
/// unknown/cross-tenant.
#[utoipa::path(
    get,
    path = "/scans/{id}/persons/{pid}/report",
    params(
        ("id" = Uuid, Path, description = "Scan id"),
        ("pid" = Uuid, Path, description = "Person id"),
        ("X-Tenant-Id" = String, Header, description = "Owning tenant id (uuid); cross-tenant -> 404")
    ),
    responses(
        (status = 200, description = "The latest persisted report version for (scan, person); carries the `X-Snapshot-Seq` header", body = ReportView),
        (status = 404, description = "Unknown scan/person, no report yet, or cross-tenant", body = ApiError)
    )
)]
pub async fn get_report(
    State(app): State<AppState>,
    Tenant(tenant): Tenant,
    Path((id, pid)): Path<(Uuid, Uuid)>,
) -> Result<impl IntoResponse, ApiError> {
    let scan_id = ScanId(id);
    let rv = app
        .scans
        .report(tenant, scan_id, PersonId(pid), &Actor::new("api"))
        .await?
        .ok_or_else(|| ApiError::not_found("report not found"))?;
    let seq = app.scans.snapshot_seq(tenant, scan_id).await?.unwrap_or(0);
    let body = ReportView {
        report_id: rv.report_id.0,
        version: rv.version,
        rendered: rv.rendered_json,
    };
    Ok((snapshot_headers(seq), Json(body)))
}

/// Parse the `Last-Event-ID` header as a `seq` cursor.
fn last_event_id(headers: &HeaderMap) -> Option<u64> {
    headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}
