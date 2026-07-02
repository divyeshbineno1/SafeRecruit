//! Credential seam — our OWN tiny async trait so the offline/test build never depends on
//! `azure_core::credentials::TokenCredential` (which forces a `Debug` supertrait + azure's
//! `AccessToken`/`Secret` types). testkit + tests inject `StaticCredentialProvider`; only the
//! `live`-gated `EntraCredential` wraps `AzureCliCredential` (which shells out to `az login`).
//! Exported (with `EntraTokenCache` + the pooled client + config) for P5's `AzureEmbedder` to reuse.

use async_trait::async_trait;
use time::OffsetDateTime;

/// A bearer token + its expiry — `time::OffsetDateTime`, the SAME type the domain `Clock` yields, so
/// the cache compares expiries with no conversion.
#[derive(Clone, Debug)]
pub struct BearerToken {
    /// The bearer string.
    pub token: String,
    /// When it expires.
    pub expires_on: OffsetDateTime,
}

/// A failure to acquire a token (ACL-flattened — no azure_core::Error crosses inward).
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    /// The credential could not produce a token.
    #[error("token acquisition failed: {0}")]
    Acquisition(String),
}

/// Fetches an Entra bearer token for a scope. Fakeable offline; live via the Azure CLI.
#[async_trait]
pub trait CredentialProvider: Send + Sync {
    /// Acquire a bearer for `scope` (e.g. `https://cognitiveservices.azure.com/.default`).
    async fn fetch(&self, scope: &str) -> Result<BearerToken, AuthError>;
}

/// A static, far-future credential for offline runs + cassette replay (no `az login`, no network).
pub struct StaticCredentialProvider {
    token: String,
    expires_on: OffsetDateTime,
}

impl StaticCredentialProvider {
    /// A non-expiring static token.
    #[must_use]
    pub fn new(token: impl Into<String>) -> Self {
        Self {
            token: token.into(),
            expires_on: time::macros::datetime!(9999-01-01 0:00 UTC),
        }
    }
}

impl Default for StaticCredentialProvider {
    fn default() -> Self {
        Self::new("offline-fake-bearer-token")
    }
}

#[async_trait]
impl CredentialProvider for StaticCredentialProvider {
    async fn fetch(&self, _scope: &str) -> Result<BearerToken, AuthError> {
        Ok(BearerToken {
            token: self.token.clone(),
            expires_on: self.expires_on,
        })
    }
}

#[cfg(feature = "live")]
pub use live::EntraCredential;

#[cfg(feature = "live")]
mod live {
    use std::sync::Arc;

    use async_trait::async_trait;
    use azure_core::credentials::TokenCredential;
    use azure_identity::AzureCliCredential;

    use super::{AuthError, BearerToken, CredentialProvider};

    /// The live Entra credential: wraps `AzureCliCredential` (shells out to `az account
    /// get-access-token`; needs `az login`). No HTTP client of its own.
    pub struct EntraCredential {
        inner: Arc<dyn TokenCredential>,
    }

    impl EntraCredential {
        /// Build from the Azure CLI credential (developer machine / `RECORD=1`).
        pub fn azure_cli() -> Result<Self, AuthError> {
            let inner =
                AzureCliCredential::new(None).map_err(|e| AuthError::Acquisition(e.to_string()))?;
            Ok(Self { inner })
        }
    }

    #[async_trait]
    impl CredentialProvider for EntraCredential {
        async fn fetch(&self, scope: &str) -> Result<BearerToken, AuthError> {
            let scopes: &[&str] = &[scope];
            let tok = self
                .inner
                .get_token(scopes, None)
                .await
                .map_err(|e| AuthError::Acquisition(e.to_string()))?;
            Ok(BearerToken {
                token: tok.token.secret().to_string(),
                expires_on: tok.expires_on,
            })
        }
    }
}
