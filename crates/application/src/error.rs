//! The composition-root-facing error umbrella. Individual concerns keep their own typed errors
//! (`ConfigError`, `BootGuardError`); `AppError` unifies them for the `?` at the binary edge.

use crate::config::ConfigError;
use crate::policy::boot_guard::BootGuardError;

/// Top-level application error surfaced to the composition roots.
#[derive(thiserror::Error, Debug)]
pub enum AppError {
    /// Configuration could not be resolved.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// The boot guard refused to start.
    #[error(transparent)]
    Boot(#[from] BootGuardError),
}
