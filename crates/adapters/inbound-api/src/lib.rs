//! `inbound-api` — the axum DRIVING adapter. A second driving adapter beside `inbound-cli`, over the
//! IDENTICAL application use-cases. Handlers are a thin ACL (extract -> Command -> service ->
//! response); all business logic lives in `ScanService`/`PolicyGate`. The SSE event stream is the
//! single source of truth the UI reflects and the integration tests assert on.

mod dto;
mod error;
mod handlers;
mod openapi;
pub mod schema;
mod sse;
mod state;
mod tenant;

pub use error::{ApiError, ApiErrorCode};
pub use handlers::SNAPSHOT_HEADER;
pub use openapi::{ApiDoc, openapi_json};
pub use schema::{events_schema_json, graph_schema_json};
pub use state::AppState;
pub use tenant::TENANT_HEADER;

use axum::Router;
use axum::routing::{get, post};
use tower_http::trace::TraceLayer;

/// Build the API router from the wired state. Path params use axum 0.8 `{param}` syntax.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(handlers::get_healthz))
        .route(
            "/scans",
            post(handlers::post_scans).get(handlers::list_scans),
        )
        .route("/scans/{id}/graph", get(handlers::get_graph))
        .route("/scans/{id}/events", get(handlers::get_events))
        .route(
            "/scans/{id}/persons/{pid}/report",
            get(handlers::get_report),
        )
        .route("/openapi.json", get(openapi::get_openapi))
        .route("/schema/events.json", get(schema::get_events_schema))
        .route("/schema/graph.json", get(schema::get_graph_schema))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
