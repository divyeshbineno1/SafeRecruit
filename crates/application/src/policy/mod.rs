//! The single PolicyGate choke point (Strategy over `PolicyProfile`) plus its config value objects
//! and the boot guard. All flows consult one gate — no scattered `if` checks.

pub mod boot_guard;
pub mod gate;
pub mod profile;
pub mod redaction;

pub use gate::PolicyGate;
