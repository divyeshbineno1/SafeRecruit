//! The `saferecruit` CLI composition root. In P0 it exposes a single `doctor` subcommand that
//! resolves the profile + config, runs the boot guard, wires the seams, and prints a structured
//! status line — or exits non-zero with a typed refusal. Business logic lives in the application,
//! never here.

use std::process::ExitCode;
use std::sync::Arc;

use application::{
    AccessLog, Actor, AppConfig, BootContext, DataClassification, Embedder, PolicyGate,
    ProfileGate, RawStore, SearchIndex, SearchService, SourceConnector, load_config,
    platform::{SeededRng, SystemClock, UuidV7IdGenerator},
    run_scan,
};
use clap::{Parser, Subcommand};
use domain::{
    Clock, DorkSpec, EfSearch, FacetFilter, FetchContext, Hints, IdGenerator, Limit, PersonName,
    PolicyProfile, QueryText, Rng, RrfK, ScanId, SearchMode, SearchQuery, TenantId,
    normalize_facet,
};
use out_connectors::{AcquisitionConfig, PublicWebConnector};
use out_llm::{AzureEmbedder, EmbedderConfig, EntraTokenCache, StaticCredentialProvider};
use out_persistence::{PostgresAccessLog, connect};
use out_rawstore::FsRawStore;
use out_search::PostgresFtsIndex;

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
    /// Render a persisted scan's graph as the canonical JSON contract — byte-identical to the
    /// API's `GET /scans/{id}/graph` body (both go through the shared `render_graph_contract`).
    Graph {
        /// The owning tenant id (a UUID).
        #[arg(long)]
        tenant: String,
        /// The scan id (a UUID).
        #[arg(long)]
        scan: String,
        /// The acting recruiter (recorded in the audit log).
        #[arg(long, default_value = "cli")]
        actor: String,
        /// Output format (`json`).
        #[arg(long, default_value = "json")]
        format: String,
    },
    /// Tenant-scoped hybrid search over golden datums; prints a deterministic JSON result.
    Search {
        /// The owning tenant id (a UUID). `--workspace`-to-tenant resolution is P6.
        #[arg(long)]
        tenant: String,
        /// Optional lexical keywords.
        #[arg(long)]
        q: Option<String>,
        /// Employer facet(s) (repeatable and/or comma-separated); normalized before matching.
        #[arg(long)]
        employer: Vec<String>,
        /// University facet(s).
        #[arg(long)]
        university: Vec<String>,
        /// Skill facet(s).
        #[arg(long)]
        skill: Vec<String>,
        /// Ranker: `facet` | `lexical` | `hybrid`.
        #[arg(long, default_value = "facet")]
        mode: String,
        /// Result limit (1..=200).
        #[arg(long, default_value_t = 50)]
        limit: u16,
        /// The acting recruiter (recorded in the audit log).
        #[arg(long, default_value = "cli")]
        actor: String,
        /// Output format (`json`).
        #[arg(long, default_value = "json")]
        format: String,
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
        Command::Graph {
            tenant,
            scan,
            actor,
            format: _,
        } => match graph_blocking(&tenant, &scan, &actor) {
            Ok(json) => {
                println!("{json}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        Command::Search {
            tenant,
            q,
            employer,
            university,
            skill,
            mode,
            limit,
            actor,
            format: _,
        } => {
            let args = SearchArgs {
                tenant: &tenant,
                q: q.as_deref(),
                employer: &employer,
                university: &university,
                skill: &skill,
                mode: &mode,
                limit,
                actor: &actor,
            };
            match search_blocking(&args) {
                Ok(json) => {
                    println!("{json}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}

/// The parsed `search` inputs, grouped so the composition fn takes a single argument.
struct SearchArgs<'a> {
    tenant: &'a str,
    q: Option<&'a str>,
    employer: &'a [String],
    university: &'a [String],
    skill: &'a [String],
    mode: &'a str,
    limit: u16,
    actor: &'a str,
}

fn search_blocking(args: &SearchArgs) -> anyhow::Result<String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(do_search(args))
}

/// Wire the Postgres hybrid index + embedder + audit log behind `SearchService`, run the query, and
/// serialize the deterministic result. Facet/Lexical never touch the embedder; Hybrid uses it (and
/// degrades to lexical if the embedder is unavailable).
async fn do_search(args: &SearchArgs<'_>) -> anyhow::Result<String> {
    let cfg: AppConfig = load_config()?;
    let gate = ProfileGate::from_profile(cfg.policy_profile);
    // Same hard fail-fast as `doctor`/`scan` before wiring any adapter.
    gate.boot_guard(&BootContext::from_config(&cfg)?)?;

    let tenant_id = TenantId(uuid::Uuid::parse_str(args.tenant)?);
    let db_url =
        std::env::var("DATABASE_URL").map_err(|_| anyhow::anyhow!("DATABASE_URL is not set"))?;
    let pool = connect(&db_url, cfg.policy_profile).await?;

    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let ids: Arc<dyn IdGenerator> = Arc::new(UuidV7IdGenerator);
    let index: Arc<dyn SearchIndex> = Arc::new(PostgresFtsIndex::new(pool.clone()));
    let log: Arc<dyn AccessLog> = Arc::new(PostgresAccessLog::new(pool, ids));

    // The embedder reuses P4's Entra cache; offline it holds a static token so Hybrid degrades to
    // lexical (Facet/Lexical never call it). AZURE_OPENAI_ENDPOINT points it at the real resource.
    let endpoint =
        std::env::var("AZURE_OPENAI_ENDPOINT").unwrap_or_else(|_| "http://localhost:0".to_string());
    let token = Arc::new(EntraTokenCache::new(
        Arc::new(StaticCredentialProvider::default()),
        "https://cognitiveservices.azure.com/.default",
        clock.clone(),
    ));
    let embedder: Arc<dyn Embedder> = Arc::new(AzureEmbedder::new(
        EmbedderConfig::for_endpoint(endpoint),
        token,
    ));

    let svc = SearchService::new(
        index,
        embedder,
        Arc::new(gate),
        log,
        clock,
        RrfK::default(),
        EfSearch::default(),
    );

    let mode = parse_mode(args.mode)?;
    let text = args.q.map(QueryText::new).transpose()?;
    let mut facets = FacetFilter::default();
    for v in split_facets(args.employer) {
        facets.employer.push(normalize_facet(&v));
    }
    for v in split_facets(args.university) {
        facets.university.push(normalize_facet(&v));
    }
    for v in split_facets(args.skill) {
        facets.skill.push(normalize_facet(&v));
    }
    let query = application::SearchQuery {
        tenant_id,
        semantic: if matches!(mode, SearchMode::Hybrid) {
            text.clone()
        } else {
            None
        },
        text,
        facets,
        mode,
        limit: Limit::new(args.limit)?,
    };

    let res = svc.search(&Actor::new(args.actor), query).await?;
    Ok(serde_json::to_string_pretty(&res)?)
}

fn parse_mode(mode: &str) -> anyhow::Result<SearchMode> {
    match mode {
        "facet" => Ok(SearchMode::Facet),
        "lexical" => Ok(SearchMode::Lexical),
        "hybrid" => Ok(SearchMode::Hybrid),
        other => anyhow::bail!("unknown --mode '{other}' (expected facet|lexical|hybrid)"),
    }
}

/// Split repeated + comma-separated facet args into trimmed, non-empty values.
fn split_facets(raw: &[String]) -> Vec<String> {
    raw.iter()
        .flat_map(|s| s.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Build a tokio runtime and drive the async acquisition slice.
fn scan_blocking(name: &str, sources: &str, max_candidates: usize) -> anyhow::Result<String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(scan(name, sources, max_candidates))
}

/// Build a tokio runtime and render a persisted scan's graph contract.
fn graph_blocking(tenant: &str, scan: &str, actor: &str) -> anyhow::Result<String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(do_graph(tenant, scan, actor))
}

/// Hydrate a persisted scan's graph over Postgres through the SHARED `ScanService::graph` +
/// `render_graph_contract`, and present it via `inbound_cli::render_graph` — the CLI half of the
/// CLI/API byte-parity guarantee (identical bytes to `GET /scans/{id}/graph`). Read-only: the scan
/// must already exist, so the node-materialization Strategy is the no-op `GraphMaterializer`.
async fn do_graph(tenant: &str, scan: &str, actor: &str) -> anyhow::Result<String> {
    use application::{Actor as ScanActor, GraphMaterializer, ScanService};
    use out_events::TokioBroadcastEventBus;
    use out_persistence::{
        PostgresAccessLog, PostgresPersonGraphRepo, PostgresReportRepo, PostgresScanRepo,
    };

    let cfg: AppConfig = load_config()?;
    let gate = ProfileGate::from_profile(cfg.policy_profile);
    // Same hard fail-fast as `doctor` before wiring any adapter.
    gate.boot_guard(&BootContext::from_config(&cfg)?)?;

    let tenant_id = TenantId(uuid::Uuid::parse_str(tenant)?);
    let scan_id = ScanId(uuid::Uuid::parse_str(scan)?);
    let db_url =
        std::env::var("DATABASE_URL").map_err(|_| anyhow::anyhow!("DATABASE_URL is not set"))?;
    let pool = connect(&db_url, cfg.policy_profile).await?;

    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let ids: Arc<dyn IdGenerator> = Arc::new(UuidV7IdGenerator);
    let graph = Arc::new(PostgresPersonGraphRepo::new(
        pool.clone(),
        clock.clone(),
        ids.clone(),
    ));
    let scans = ScanService::new(
        graph,
        Arc::new(PostgresScanRepo::new(pool.clone())),
        Arc::new(PostgresReportRepo::new(pool.clone())),
        Arc::new(TokioBroadcastEventBus::new()),
        Arc::new(gate),
        Arc::new(PostgresAccessLog::new(pool, ids)),
        clock,
        Arc::new(UuidV7IdGenerator),
        Arc::new(GraphMaterializer),
    );

    let (contract, _seq) = scans
        .graph(tenant_id, scan_id, &ScanActor::new(actor))
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(inbound_cli::render_graph(&contract))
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
