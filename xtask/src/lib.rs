//! xtask library surface — the dependency-direction checker, the handler-purity arch-check and the
//! contract-doc emitter, exposed so they can be unit-tested without touching the real workspace.

pub mod dep_direction;
pub mod gen_openapi;
pub mod handler_purity;
