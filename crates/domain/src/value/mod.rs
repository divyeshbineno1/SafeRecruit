//! Immutable, self-validating value objects — the in-memory shape of the P2 bitemporal store.

pub mod confidence;
pub mod datum;
pub mod edge;
pub mod identity;
pub mod person;
pub mod provenance;
pub mod span;

// P3 acquisition value objects (pure & sync; the async ports live in the application layer).
pub mod acquisition;
pub mod dork;
pub mod fetch_context;
pub mod full_text;
pub mod person_name;
pub mod politeness;
pub mod raw_capture;
pub mod sha256;
pub mod unavailable;
