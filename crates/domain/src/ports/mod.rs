//! Pure/sync domain ports. Async **driven** ports (repos, connectors, LLM, search, ...) do NOT
//! live here — they are application-layer (`crates/application/src/ports`) so `async-trait` never
//! reaches the domain. Only these deterministic seams are seeded in the domain.

pub mod clock;
pub mod id_generator;
pub mod rng;

pub use clock::Clock;
pub use id_generator::IdGenerator;
pub use rng::Rng;
