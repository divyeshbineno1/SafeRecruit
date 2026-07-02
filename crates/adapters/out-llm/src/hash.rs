//! sha256 helper — the domain only HOLDS a `Sha256Digest`; computing it needs `sha2`, which lives
//! adapter-side (the domain allowlist forbids it). Used for prompt/schema drift hashes.

use domain::Sha256Digest;
use sha2::{Digest, Sha256};

/// Hash `bytes` into a `Sha256Digest`.
#[must_use]
pub(crate) fn sha256(bytes: &[u8]) -> Sha256Digest {
    let mut h = Sha256::new();
    h.update(bytes);
    Sha256Digest::from_bytes(h.finalize().into())
}
