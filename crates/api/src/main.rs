//! The API composition root. Resolves the policy profile, runs the fail-fast boot guard (before any
//! adapter), wires the real adapters behind `Arc<dyn Port>`, and serves the axum router. The event
//! bus is shared between the ScanService (publisher) and the SSE handlers (subscribers).

use std::net::SocketAddr;
use std::sync::Arc;

use application::platform::{SystemClock, UuidV7IdGenerator};
use application::{BootContext, PolicyGate, ProfileGate, ScanService, load_config};
use domain::{Clock, IdGenerator};
use inbound_api::{AppState, router};
use out_events::TokioBroadcastEventBus;
use out_persistence::{
    PostgresAccessLog, PostgresPersonGraphRepo, PostgresReportRepo, PostgresScanRepo, connect,
};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing();
    if let Err(e) = run().await {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
    Ok(())
}

async fn run() -> anyhow::Result<()> {
    let cfg = load_config()?;
    let gate = ProfileGate::from_profile(cfg.policy_profile);
    // Fail-fast BEFORE wiring any adapter (refuse dev vs a prod/real-PII datastore).
    let ctx = BootContext::from_config(&cfg)?;
    gate.boot_guard(&ctx)?;

    let db_url = cfg
        .database_url
        .clone()
        .or_else(|| std::env::var("DATABASE_URL").ok())
        .ok_or_else(|| anyhow::anyhow!("DATABASE_URL is not set"))?;
    // Second guard: dev refuses a non-'dev'-tagged datastore (reads saferecruit_meta).
    let pool = connect(&db_url, cfg.policy_profile).await?;

    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let ids: Arc<dyn IdGenerator> = Arc::new(UuidV7IdGenerator);

    let graph = Arc::new(PostgresPersonGraphRepo::new(
        pool.clone(),
        clock.clone(),
        ids.clone(),
    ));
    let scan_repo = Arc::new(PostgresScanRepo::new(pool.clone()));
    let report_repo = Arc::new(PostgresReportRepo::new(pool.clone()));
    let access = Arc::new(PostgresAccessLog::new(pool.clone(), ids.clone()));
    let events = Arc::new(TokioBroadcastEventBus::new());

    let scans = Arc::new(ScanService::new(
        graph,
        scan_repo,
        report_repo,
        events.clone(),
        Arc::new(gate),
        access,
        clock,
        ids,
    ));

    let keepalive = std::env::var("SSE_KEEPALIVE_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(15);
    let state = AppState::new(scans, events, keepalive);
    let app = router(state);

    let addr: SocketAddr = std::env::var("API_BIND_ADDR")
        .unwrap_or_else(|_| "0.0.0.0:8080".to_string())
        .parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(%addr, profile = ?cfg.policy_profile, "saferecruit-api listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("shutdown signal received");
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}
