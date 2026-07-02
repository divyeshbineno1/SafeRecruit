//! The `saferecruit` CLI composition root. In P0 it exposes a single `doctor` subcommand that
//! resolves the profile + config, runs the boot guard, wires the seams, and prints a structured
//! status line — or exits non-zero with a typed refusal. Business logic lives in the application,
//! never here.

use std::process::ExitCode;
use std::sync::Arc;

use application::{
    AppConfig, BootContext, DataClassification, PolicyGate, ProfileGate, load_config,
    platform::{SeededRng, SystemClock, UuidV7IdGenerator},
};
use clap::{Parser, Subcommand};
use domain::{Clock, IdGenerator, PolicyProfile, Rng};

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
    }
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
