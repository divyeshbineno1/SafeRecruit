//! Identity — a platform account (Instagram/LinkedIn/…) that entity-resolution merges onto a
//! canonical `Person`.

use crate::error::DomainError;
use crate::ids::{IdentityId, TenantId};
use crate::value::confidence::Confidence;
use crate::value::provenance::Provenance;

/// The platform an identity lives on. `Other` is an escape hatch for new platforms.
#[derive(Clone, PartialEq, Eq, Hash, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    /// Instagram.
    Instagram,
    /// LinkedIn.
    LinkedIn,
    /// X (Twitter).
    X,
    /// TikTok.
    TikTok,
    /// The public web.
    PublicWeb,
    /// Any other platform.
    Other(Box<str>),
}

/// A normalized platform handle: trimmed + case-folded at construction; never empty.
#[derive(
    Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
pub struct Handle(String);

impl Handle {
    /// Construct a handle, normalizing (trim + lowercase) and rejecting an empty result.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, DomainError> {
        let normalized = raw.as_ref().trim().to_lowercase();
        if normalized.is_empty() {
            return Err(DomainError::InvalidHandle);
        }
        Ok(Self(normalized))
    }

    /// The normalized handle.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A platform identity carrying its own provenance/confidence.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct Identity {
    /// Identity id.
    pub id: IdentityId,
    /// Owning tenant.
    pub tenant: TenantId,
    /// The platform.
    pub platform: Platform,
    /// The normalized handle.
    pub handle: Handle,
    /// A display name if the platform exposes one.
    pub display: Option<String>,
    /// Provenance for this identity capture (recording seam).
    pub provenance: Provenance,
    /// Confidence this identity is real/as-described.
    pub confidence: Confidence,
}
