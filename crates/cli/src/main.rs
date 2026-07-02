//! The `saferecruit` CLI composition root. In P0 it exposes a single `doctor` subcommand that
//! resolves the profile + config, runs the boot guard, wires the seams, and prints a structured
//! status line — or exits non-zero with a typed refusal. Business logic lives in the application,
//! never here.

use std::process::ExitCode;
use std::sync::Arc;

use application::{
    AppConfig, BootContext, DataClassification, PolicyGate, ProfileGate, RawStore, SourceConnector,
    load_config,
    platform::{SeededRng, SystemClock, UuidV7IdGenerator},
    run_scan,
};
use clap::{Parser, Subcommand};
use domain::{
    Clock, DorkSpec, FetchContext, Hints, IdGenerator, PersonName, PolicyProfile, Rng, ScanId,
    SearchQuery, TenantId,
};
use out_connectors::{AcquisitionConfig, PublicWebConnector};
use out_rawstore::FsRawStore;

#[derive(Parser)]
#[command(name = "saferecruit", version, about = "SafeRecruit CLI")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Resolve profile + config, run the boot guard, and print a structured status line.
    Doctor,
    /// Depth-0 public-web acquisition: discover + politely fetch, printing a JSON report.
    Scan {
        /// The candidate name to search for.
        #[arg(long)]
        name: String,
        /// Comma-separated sources (P3 supports `public_web`).
        #[arg(long, default_value = "public_web")]
        sources: String,
        /// Recursion depth (P3 is depth-0 only).
        #[arg(long, default_value_t = 0)]
        depth: u32,
        /// Output format (P3 supports `json`).
        #[arg(long, default_value = "json")]
        format: String,
        /// Max candidates to fetch.
        #[arg(long, default_value_t = 5)]
        max_candidates: usize,
    },
}

fn main() -> ExitCode {
    init_tracing();
    let cli = Cli::parse();
    match cli.command {
        Command::Doctor => match doctor() {
            Ok(line) => {
                println!("{line}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Command::Scan {
            name,
            sources,
            depth: _,
            format: _,
            max_candidates,
        } => match scan_blocking(&name, &sources, max_candidates) {
            Ok(json) => {
                println!("{json}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
    }
}

/// Build a tokio runtime and drive the async acquisition slice.
fn scan_blocking(name: &str, sources: &str, max_candidates: usize) -> anyhow::Result<String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(scan(name, sources, max_candidates))
}

async fn scan(name: &str, sources: &str, max_candidates: usize) -> anyhow::Result<String> {
    if !sources.split(',').any(|s| s.trim() == "public_web") {
        anyhow::bail!("P3 supports only --sources public_web (got '{sources}')");
    }
    let cfg: AppConfig = load_config()?;
    let gate = ProfileGate::from_profile(cfg.policy_profile);
    // Same hard fail-fast as `doctor` before wiring any adapter.
    gate.boot_guard(&BootContext::from_config(&cfg)?)?;

    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let ids: Arc<dyn IdGenerator> = Arc::new(UuidV7IdGenerator);

    // Content-addressed raw store (dev refuses a prod-marked root).
    let root = std::env::var("RAW_STORE_ROOT").unwrap_or_else(|_| "./.saferecruit-raw".to_string());
    let store: Arc<dyn RawStore> = Arc::new(FsRawStore::new(root, cfg.policy_profile)?);

    // The public-web connector (SearXNG discovery + polite fetch).
    let searxng_url = cfg
        .searxng_url
        .clone()
        .or_else(|| std::env::var("SEARXNG_URL").ok())
        .ok_or_else(|| anyhow::anyhow!("SEARXNG_URL is not set"))?;
    let acq_cfg = AcquisitionConfig {
        searxng_url,
        ..AcquisitionConfig::default()
    };
    let connectors: Vec<Arc<dyn SourceConnector>> =
        vec![Arc::new(PublicWebConnector::new(acq_cfg, store)?)];

    let fctx = FetchContext {
        tenant_id: TenantId(ids.next_id()),
        scan_id: ScanId(ids.next_id()),
        politeness: gate.resolve_politeness(""),
        clock,
        ids: ids.clone(),
    };
    let query = SearchQuery {
        name: PersonName::new(name)?,
        hints: Hints::default(),
        dork: DorkSpec::default(),
        page: 1,
    };

    let report = run_scan(&connectors, &query, &fctx, max_candidates).await?;
    Ok(serde_json::to_string_pretty(&report)?)
}

fn doctor() -> anyhow::Result<String> {
    let cfg: AppConfig = load_config()?;
    let gate = ProfileGate::from_profile(cfg.policy_profile);
    let ctx = BootContext::from_config(&cfg)?;

    // The hard fail-fast: refuse before wiring any adapter.
    gate.boot_guard(&ctx)?;

    // Wire the seams exactly once (P0 proves they are Arc<dyn Port>-injectable; unused for now).
    let _clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let _ids: Arc<dyn IdGenerator> = Arc::new(UuidV7IdGenerator);
    let _rng: Arc<dyn Rng> = Arc::new(SeededRng::from_entropy());

    let datastore = ctx
        .datastore
        .as_ref()
        .map_or_else(|| "none".to_string(), |d| host_class_str(d.host_class()));

    tracing::info!(
        profile = %profile_str(cfg.policy_profile),
        datastore = %datastore,
        data_class = %class_str(cfg.data_classification),
        recording_all_on = gate.recording().all_on(),
        "boot ok"
    );

    Ok(format!(
        "boot ok (profile={}, datastore={}, data_class={})",
        profile_str(cfg.policy_profile),
        datastore,
        class_str(cfg.data_classification),
    ))
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}

fn profile_str(p: PolicyProfile) -> &'static str {
    match p {
        PolicyProfile::Dev => "dev",
        PolicyProfile::Compliant => "compliant",
        PolicyProfile::Prod => "prod",
    }
}

fn class_str(c: DataClassification) -> &'static str {
    match c {
        DataClassification::Synthetic => "synthetic",
        DataClassification::Fixture => "fixture",
        DataClassification::RealPii => "real_pii",
        DataClassification::Unknown => "unknown",
    }
}

fn host_class_str(h: application::HostClass) -> String {
    match h {
        application::HostClass::Loopback => "loopback",
        application::HostClass::LocalDocker => "local_docker",
        application::HostClass::Remote => "remote",
    }
    .to_string()
}
