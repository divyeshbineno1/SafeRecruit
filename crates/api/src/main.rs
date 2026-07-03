//! The API composition root. Resolves the policy profile, runs the fail-fast boot guard (before any
//! adapter), wires the real adapters behind `Arc<dyn Port>`, and serves the axum router. The event
//! bus is shared between the ScanService (publisher) and the SSE handlers (subscribers).

use std::net::SocketAddr;
use std::sync::Arc;

use application::platform::{SystemClock, UuidV7IdGenerator};
use application::{
    AcquisitionMaterializer, BootContext, GraphMaterializer, LLMEnricher, MaterializeConfig,
    NodeMaterializer, PipelineConfig, PipelineParts, PolicyGate, ProfileGate, RawStore,
    ScanService, SourceConnector, load_config,
};
use domain::{Clock, IdGenerator};
use inbound_api::{AppState, router};
use out_connectors::{AcquisitionConfig, PublicWebConnector};
use out_events::TokioBroadcastEventBus;
use out_llm::{
    AzureConfig, AzureFoundryEnricher, EntraCredential, EntraTokenCache, TiktokenChunker,
};
use out_persistence::{
    PostgresAccessLog, PostgresExtractionRepo, PostgresPersonGraphRepo, PostgresReportRepo,
    PostgresScanRepo, connect,
};
use out_rawstore::FsRawStore;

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
    let gate: Arc<dyn PolicyGate> = Arc::new(gate);

    let graph = Arc::new(PostgresPersonGraphRepo::new(
        pool.clone(),
        clock.clone(),
        ids.clone(),
    ));
    let scan_repo = Arc::new(PostgresScanRepo::new(pool.clone()));
    let report_repo = Arc::new(PostgresReportRepo::new(pool.clone()));
    let access = Arc::new(PostgresAccessLog::new(pool.clone(), ids.clone()));
    let events = Arc::new(TokioBroadcastEventBus::new());

    let materializer = build_materializer(
        &cfg,
        &pool,
        graph.clone(),
        gate.clone(),
        clock.clone(),
        ids.clone(),
    )?;

    let scans = Arc::new(ScanService::new(
        graph,
        scan_repo,
        report_repo,
        events.clone(),
        gate,
        access,
        clock,
        ids,
        materializer,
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

/// Wire the node-materialization strategy. Live acquisition needs SEARXNG_URL (discovery) +
/// AZURE_OPENAI_ENDPOINT (extraction); without them the api serves explicit-root scans only over
/// the already-materialized graph — logged loudly at boot, never a silent degradation.
fn build_materializer(
    cfg: &application::AppConfig,
    pool: &sqlx::PgPool,
    graph: Arc<PostgresPersonGraphRepo>,
    gate: Arc<dyn PolicyGate>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGenerator>,
) -> anyhow::Result<Arc<dyn NodeMaterializer>> {
    let searxng_url = cfg
        .searxng_url
        .clone()
        .or_else(|| std::env::var("SEARXNG_URL").ok());
    let llm_endpoint = std::env::var("AZURE_OPENAI_ENDPOINT").ok();
    let (Some(searxng_url), Some(llm_endpoint)) = (searxng_url, llm_endpoint) else {
        tracing::warn!(
            "live acquisition DISABLED (set SEARXNG_URL + AZURE_OPENAI_ENDPOINT to enable) — \
             POST /scans requires an explicit `root` over the already-materialized graph"
        );
        return Ok(Arc::new(GraphMaterializer));
    };

    let raw_root =
        std::env::var("RAW_STORE_ROOT").unwrap_or_else(|_| "./.saferecruit-raw".to_string());
    let store: Arc<dyn RawStore> = Arc::new(FsRawStore::new(raw_root, cfg.policy_profile)?);
    let acq_cfg = AcquisitionConfig {
        searxng_url,
        ..AcquisitionConfig::default()
    };
    let connectors: Vec<Arc<dyn SourceConnector>> =
        vec![Arc::new(PublicWebConnector::new(acq_cfg, store)?)];

    let token = Arc::new(EntraTokenCache::new(
        Arc::new(EntraCredential::azure_cli()?),
        "https://cognitiveservices.azure.com/.default",
        clock.clone(),
    ));
    let enricher: Arc<dyn LLMEnricher> = Arc::new(AzureFoundryEnricher::new(
        AzureConfig::reasoning(llm_endpoint),
        token,
    )?);
    let parts = PipelineParts {
        enricher,
        chunker: Arc::new(TiktokenChunker::new(6_000)),
        // run-only: the SCAN owns the per-(scan,node) person-graph write; the extraction_run row
        // stays a content-idempotent provenance ledger (no assertions).
        extraction: Arc::new(PostgresExtractionRepo::run_only(
            pool.clone(),
            clock.clone(),
            ids.clone(),
        )),
        config: PipelineConfig::default(),
    };

    tracing::info!("live acquisition ENABLED (SearXNG discovery + Azure Foundry extraction)");
    Ok(Arc::new(AcquisitionMaterializer::new(
        connectors,
        graph,
        parts,
        gate,
        clock,
        ids,
        MaterializeConfig::default(),
    )))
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
