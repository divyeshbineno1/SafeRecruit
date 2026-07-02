//! `Sha256Digest` — a content-address VALUE. The domain only *holds* the digest (32 bytes, hex
//! wire form); *computing* it needs `sha2`, which is not on the domain allowlist, so hashing lives
//! in the adapters (out-rawstore/out-connectors). Serialized as a lowercase hex string for stable,
//! human-inspectable bytes (the on-disk RawStore path is `blob/<aa>/<bb>/<hex>`).

use crate::error::DomainError;

/// A 32-byte SHA-256 digest, content-addressing a raw blob or a `full_text` projection.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Sha256Digest([u8; 32]);

impl Sha256Digest {
    /// Wrap 32 raw digest bytes (the adapter computed them with `sha2`).
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Parse a 64-char lowercase-or-uppercase hex string; rejects wrong length / non-hex.
    pub fn from_hex(s: &str) -> Result<Self, DomainError> {
        if s.len() != 64 {
            return Err(DomainError::InvalidDigest);
        }
        let mut out = [0u8; 32];
        let bytes = s.as_bytes();
        for (i, slot) in out.iter_mut().enumerate() {
            let hi = hex_val(bytes[i * 2]).ok_or(DomainError::InvalidDigest)?;
            let lo = hex_val(bytes[i * 2 + 1]).ok_or(DomainError::InvalidDigest)?;
            *slot = (hi << 4) | lo;
        }
        Ok(Self(out))
    }

    /// The 32 raw bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Lowercase 64-char hex form (the canonical wire + filesystem representation).
    #[must_use]
    pub fn to_hex(&self) -> String {
        let mut s = String::with_capacity(64);
        for b in self.0 {
            s.push(hex_digit(b >> 4));
            s.push(hex_digit(b & 0x0f));
        }
        s
    }

    /// The two directory-fanout shards (`aa`, `bb` = first two hex byte-pairs) for the RawStore path.
    #[must_use]
    pub fn shard(&self) -> (String, String) {
        let hex = self.to_hex();
        (hex[0..2].to_string(), hex[2..4].to_string())
    }
}

const fn hex_digit(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        _ => (b'a' + (nibble - 10)) as char,
    }
}

const fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

impl std::fmt::Display for Sha256Digest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl serde::Serialize for Sha256Digest {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> serde::Deserialize<'de> for Sha256Digest {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Self::from_hex(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip_and_shard() {
        let d = Sha256Digest::from_bytes([0xab; 32]);
        assert_eq!(d.to_hex().len(), 64);
        assert_eq!(d.to_hex(), "ab".repeat(32));
        assert_eq!(Sha256Digest::from_hex(&d.to_hex()).unwrap(), d);
        assert_eq!(d.shard(), ("ab".to_string(), "ab".to_string()));
    }

    #[test]
    fn rejects_bad_hex() {
        assert!(Sha256Digest::from_hex("xyz").is_err());
        assert!(Sha256Digest::from_hex(&"zz".repeat(32)).is_err());
        assert!(Sha256Digest::from_hex(&"a".repeat(63)).is_err());
    }

    #[test]
    fn serde_is_hex_string() {
        let d = Sha256Digest::from_bytes([1u8; 32]);
        let j = serde_json::to_string(&d).unwrap();
        assert_eq!(j, format!("\"{}\"", "01".repeat(32)));
        assert_eq!(serde_json::from_str::<Sha256Digest>(&j).unwrap(), d);
    }
}
