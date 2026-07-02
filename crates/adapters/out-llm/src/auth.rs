//! `EntraTokenCache` — an expiry-aware bearer-token cache over a [`CredentialProvider`], with an
//! INJECTED `Clock` so refresh timing is unit-testable (`AzureCliCredential` itself does NOT cache —
//! every call shells out — so this wrapper is necessary, not just an optimization). Exported for P5's
//! `AzureEmbedder` to reuse verbatim.

use std::sync::Arc;

use domain::Clock;
use tokio::sync::Mutex;

use crate::credential::{AuthError, BearerToken, CredentialProvider};

/// Refresh-skew: refresh when the cached token has less than this left (guards mid-call expiry).
const DEFAULT_SKEW: time::Duration = time::Duration::minutes(5);

/// A shared, expiry-aware Entra token cache.
pub struct EntraTokenCache {
    cred: Arc<dyn CredentialProvider>,
    scope: String,
    skew: time::Duration,
    clock: Arc<dyn Clock>,
    cached: Mutex<Option<BearerToken>>,
}

impl EntraTokenCache {
    /// Build a cache for `scope`, using the injected `clock` for expiry checks.
    #[must_use]
    pub fn new(
        cred: Arc<dyn CredentialProvider>,
        scope: impl Into<String>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            cred,
            scope: scope.into(),
            skew: DEFAULT_SKEW,
            clock,
            cached: Mutex::new(None),
        }
    }

    /// Return a cached bearer if `now + skew < expires_on`, else refresh exactly once.
    pub async fn bearer(&self) -> Result<String, AuthError> {
        let now = self.clock.now();
        {
            let guard = self.cached.lock().await;
            if let Some(tok) = guard.as_ref()
                && tok.expires_on - now > self.skew
            {
                return Ok(tok.token.clone());
            }
        }
        let fresh = self.cred.fetch(&self.scope).await?;
        let token = fresh.token.clone();
        *self.cached.lock().await = Some(fresh);
        Ok(token)
    }
}
