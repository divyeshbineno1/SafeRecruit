//! Deterministic serialization used by determinism/golden tests. `serde_json` preserves struct
//! field order and `BTreeMap`/`IndexMap` iterate deterministically, so the output is byte-stable —
//! an accidental `std::HashMap` in a serialized type is exactly what the canonical-serialization
//! property test catches.

/// Serialize `v` to canonical JSON bytes.
///
/// # Panics
/// Panics only if `T`'s `Serialize` impl fails (e.g. a map with non-string keys) — a programming
/// error surfaced loudly in tests, never reached with the graph types.
#[must_use]
pub fn canonical_json<T: serde::Serialize>(v: &T) -> Vec<u8> {
    serde_json::to_vec(v).expect("canonical_json: serialization must not fail")
}
