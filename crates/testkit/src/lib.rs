//! Test kit: deterministic fakes, canonical serialization, and shared port-contract suites that
//! BOTH the fake and the real impl must pass (so fakes can't drift from reality). Consumed as a
//! dev-dependency across the workspace.

pub mod canonical;
pub mod contract;
pub mod fakes;
pub mod seams;

pub use canonical::canonical_json;
pub use fakes::FakePolicyGate;
pub use seams::{SeededRng, SeqIdGenerator, TestClock};
