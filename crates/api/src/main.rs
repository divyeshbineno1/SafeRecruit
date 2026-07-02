//! The API composition root. In P0 it performs the SAME boot sequence as the CLI (resolve config →
//! run the boot guard → wire seams) and then exits — the axum server wiring is P6. Keeping the
//! boot sequence identical proves the fail-fast guard protects every entrypoint, not just the CLI.

use std::process::ExitCode;
use std::sync::Arc;

use application::{BootContext, PolicyGate, ProfileGate, load_config, platform::SystemClock};
use domain::Clock;

fn main() -> ExitCode {
    init_tracing();
    match boot() {
        Ok(()) => {
            tracing::info!("api boot ok (server wiring arrives in P6)");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn boot() -> anyhow::Result<()> {
    let cfg = load_config()?;
    let gate = ProfileGate::from_profile(cfg.policy_profile);
    let ctx = BootContext::from_config(&cfg)?;
    gate.boot_guard(&ctx)?;

    // Seams are injectable here too (unused until P6 wires the server).
    let _clock: Arc<dyn Clock> = Arc::new(SystemClock);
    Ok(())
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}
