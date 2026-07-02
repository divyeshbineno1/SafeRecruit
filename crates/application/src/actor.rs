//! `Actor` — the authenticated caller a use-case needs for scope + audit. It is application state,
//! NOT a port input (no `SearchIndex`/`Embedder` method takes an `Actor`): the recruiter identity is
//! recorded in the access log and (later) drives per-tenant authz, but the durable index knows only
//! `tenant_id`.

/// The authenticated caller of a use-case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Actor {
    id: String,
}

impl Actor {
    /// Construct from a stable actor identifier (e.g. a user id / service principal).
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self { id: id.into() }
    }

    /// The actor id (recorded in the audit log).
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }
}
