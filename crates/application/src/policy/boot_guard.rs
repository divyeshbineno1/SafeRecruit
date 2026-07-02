//! The boot guard — a fail-safe recording seam (always on in every profile), not a restriction.
//! Under `dev` it refuses to boot against a remote / prod-shaped datastore or real PII, returning
//! a typed error, never a panic. `compliant`/`prod` do not refuse remote (only `dev` does), so the
//! dual-profile test can assert "compliant accepts, dev refuses".

use crate::config::{AppConfig, ConfigError};
use domain::PolicyProfile;

/// How the operator classified the data the process will touch.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataClassification {
    /// Fabricated data. The only class `dev` runs on freely.
    #[default]
    Synthetic,
    /// Committed test fixtures.
    Fixture,
    /// Real candidate PII — never permitted under `dev`.
    RealPii,
    /// Unclassified — treated as PII under `dev` unless explicitly allowed.
    Unknown,
}

/// The locality class of a datastore host.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HostClass {
    /// `127.0.0.1` / `::1` / `localhost` / unix socket.
    Loopback,
    /// A docker-compose service host (`postgres`, `searxng`).
    LocalDocker,
    /// Anything else — public hosts, DNS names, AND RFC1918 private ranges (a private cloud
    /// subnet is still prod-shaped).
    Remote,
}

/// A parsed datastore URL. Parsing NEVER opens a connection and NEVER panics.
#[derive(Clone, Debug)]
pub struct DatastoreDescriptor {
    /// URL scheme (e.g. `postgres`).
    pub scheme: String,
    /// Host (empty for a unix-socket URL with no host).
    pub host: String,
    /// Port, if present.
    pub port: Option<u16>,
    /// Database/path (leading `/` stripped).
    pub database: String,
    /// `sslmode` query parameter, if present.
    pub sslmode: Option<String>,
}

impl DatastoreDescriptor {
    /// Parse a `DATABASE_URL` into a descriptor. Returns a typed error on garbage — never panics.
    pub fn parse(database_url: &str) -> Result<Self, ConfigError> {
        let url = url::Url::parse(database_url)
            .map_err(|e| ConfigError::InvalidDatastoreUrl(format!("{database_url}: {e}")))?;
        let host = url.host_str().unwrap_or("").to_string();
        let database = url.path().trim_start_matches('/').to_string();
        let sslmode = url
            .query_pairs()
            .find(|(k, _)| k == "sslmode")
            .map(|(_, v)| v.into_owned());
        Ok(Self {
            scheme: url.scheme().to_string(),
            host,
            port: url.port(),
            database,
            sslmode,
        })
    }

    /// Classify the host locality.
    #[must_use]
    pub fn host_class(&self) -> HostClass {
        // `url::host_str()` keeps the brackets on an IPv6 literal (`[::1]`) — strip them so the
        // loopback address matches.
        let h = self
            .host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        match h.as_str() {
            // Empty host => unix-socket / local connection.
            "" | "localhost" | "127.0.0.1" | "::1" => HostClass::Loopback,
            "postgres" | "searxng" => HostClass::LocalDocker,
            _ => HostClass::Remote,
        }
    }

    /// Whether `sslmode` requests TLS (a prod-shape signal).
    #[must_use]
    pub fn is_tls_required(&self) -> bool {
        matches!(
            self.sslmode.as_deref(),
            Some("require") | Some("verify-ca") | Some("verify-full")
        )
    }
}

/// Everything the boot guard needs, resolved once at a composition root.
#[derive(Clone, Debug)]
pub struct BootContext {
    /// The resolved profile.
    pub profile: PolicyProfile,
    /// The parsed datastore, if a `DATABASE_URL` was supplied.
    pub datastore: Option<DatastoreDescriptor>,
    /// The declared data classification.
    pub data_classification: DataClassification,
    /// Explicit opt-in to pair `dev` with an unclassified (`Unknown`) store. Never overrides PII.
    pub allow_real_data: bool,
}

impl BootContext {
    /// Build a boot context from resolved config, parsing the datastore URL if present.
    pub fn from_config(cfg: &AppConfig) -> Result<Self, ConfigError> {
        let datastore = match &cfg.database_url {
            Some(u) => Some(DatastoreDescriptor::parse(u)?),
            None => None,
        };
        Ok(Self {
            profile: cfg.policy_profile,
            datastore,
            data_classification: cfg.data_classification,
            allow_real_data: cfg.allow_real_data,
        })
    }
}

/// Typed boot-guard refusals.
#[derive(thiserror::Error, Debug)]
pub enum BootGuardError {
    /// Dev pointed at a non-loopback host.
    #[error("dev profile refuses to boot against a non-local datastore host `{host}` ({reason})")]
    DevRefusesRemoteDatastore {
        /// The offending host.
        host: String,
        /// Why it was refused.
        reason: String,
    },
    /// Dev pointed at real (or unclassified) PII.
    #[error(
        "dev profile refuses to boot against real PII (data_classification={class:?}); dev runs on synthetic/fixture data only"
    )]
    DevRefusesRealPii {
        /// The offending classification.
        class: DataClassification,
    },
    /// Dev pointed at a datastore carrying a production-shape signal (e.g. `sslmode=require`).
    #[error("dev profile refuses a production-shaped datastore: {signal}")]
    DevRefusesProdShape {
        /// The prod-shape signal detected.
        signal: String,
    },
}

/// Evaluate the boot guard for a profile. Total: returns `Ok` XOR a typed error, never panics.
pub fn evaluate(profile: PolicyProfile, ctx: &BootContext) -> Result<(), BootGuardError> {
    match profile {
        // Only dev refuses; compliant/prod may legitimately reach a remote datastore.
        PolicyProfile::Compliant | PolicyProfile::Prod => Ok(()),
        PolicyProfile::Dev => evaluate_dev(ctx),
    }
}

fn evaluate_dev(ctx: &BootContext) -> Result<(), BootGuardError> {
    // (1) Classification check runs first and is independent of any datastore.
    match ctx.data_classification {
        // PII is NEVER overridable, even with allow_real_data.
        DataClassification::RealPii => {
            return Err(BootGuardError::DevRefusesRealPii {
                class: DataClassification::RealPii,
            });
        }
        // Unknown is refused unless the operator explicitly opts in.
        DataClassification::Unknown if !ctx.allow_real_data => {
            return Err(BootGuardError::DevRefusesRealPii {
                class: DataClassification::Unknown,
            });
        }
        _ => {}
    }

    // (2) Host check — skipped entirely when there is no datastore to connect to.
    if let Some(ds) = &ctx.datastore {
        match ds.host_class() {
            HostClass::Loopback | HostClass::LocalDocker => {}
            HostClass::Remote => {
                if ds.is_tls_required() {
                    return Err(BootGuardError::DevRefusesProdShape {
                        signal: format!(
                            "sslmode={} with remote host `{}`",
                            ds.sslmode.as_deref().unwrap_or("require"),
                            ds.host
                        ),
                    });
                }
                return Err(BootGuardError::DevRefusesRemoteDatastore {
                    host: ds.host.clone(),
                    reason: "host classified Remote; dev runs on synthetic/fixture data only"
                        .to_string(),
                });
            }
        }
    }

    Ok(())
}
