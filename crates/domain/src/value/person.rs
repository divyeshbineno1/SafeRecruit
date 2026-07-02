//! Person — the canonical node the graph is built around (distinct from a platform `Identity`).

use indexmap::IndexSet;

use crate::ids::{IdentityId, PersonId, TenantId};

/// A canonical person. `identities` is insertion-ordered (`IndexSet`) for deterministic
/// serialization.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct Person {
    /// Person id.
    pub id: PersonId,
    /// Owning tenant.
    pub tenant: TenantId,
    /// Best-known display name (may be absent).
    pub display_name: Option<String>,
    /// The platform identities resolved onto this person (insertion-ordered).
    pub identities: IndexSet<IdentityId>,
}

impl Person {
    /// A person with no resolved identities yet.
    #[must_use]
    pub fn new(id: PersonId, tenant: TenantId, display_name: Option<String>) -> Self {
        Self {
            id,
            tenant,
            display_name,
            identities: IndexSet::new(),
        }
    }

    /// Builder-style: attach an identity (idempotent, insertion-ordered).
    #[must_use]
    pub fn with_identity(mut self, identity: IdentityId) -> Self {
        self.identities.insert(identity);
        self
    }
}
