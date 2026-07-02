//! Edge — a provenance-bearing relationship between two canonical persons. Cross-tenant edges are
//! a construction-time `DomainError` (tenant isolation begins at the type level).

use crate::error::DomainError;
use crate::ids::{EdgeId, PersonId, TenantId};
use crate::value::confidence::Confidence;
use crate::value::person::Person;
use crate::value::provenance::Provenance;
use crate::value::span::SourceSpan;

/// The kind of relationship an edge encodes. `Other` is an escape hatch.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    /// One tagged the other.
    Tagged,
    /// One mentioned the other.
    Mentioned,
    /// They appear together.
    AppearsWith,
    /// One follows the other.
    Follows,
    /// One employs the other.
    Employs,
    /// They studied together.
    StudiedWith,
    /// They are the same real-world person (entity resolution).
    SameAs,
    /// Any other relationship.
    Other(Box<str>),
}

/// A relationship edge with mandatory provenance/confidence and valid-time.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct Edge {
    /// Edge id.
    pub id: EdgeId,
    /// Owning tenant (must match both endpoints).
    pub tenant: TenantId,
    /// Source person.
    pub src: PersonId,
    /// Destination person.
    pub dst: PersonId,
    /// The relation.
    pub relation: Relation,
    /// Whether the relation is directed.
    pub directed: bool,
    /// Confidence in the edge (recording seam).
    pub confidence: Confidence,
    /// Provenance (recording seam).
    pub provenance: Provenance,
    /// Optional grounding span.
    pub source_span: Option<SourceSpan>,
    /// Valid-time interval.
    pub valid_time: ValidIntervalRef,
}

/// Re-export alias so `edge.rs` reads naturally; the type lives in `datum.rs`.
pub use crate::value::datum::ValidInterval as ValidIntervalRef;

impl Edge {
    /// Connect two persons, enforcing that both endpoints and the edge share one tenant. Returns
    /// `CrossTenantEdge` otherwise. This is the guarded construction path.
    #[allow(clippy::too_many_arguments)]
    pub fn connect(
        id: EdgeId,
        src: &Person,
        dst: &Person,
        relation: Relation,
        directed: bool,
        confidence: Confidence,
        provenance: Provenance,
        source_span: Option<SourceSpan>,
        valid_time: ValidIntervalRef,
    ) -> Result<Self, DomainError> {
        if src.tenant != dst.tenant {
            return Err(DomainError::CrossTenantEdge);
        }
        Ok(Self {
            id,
            tenant: src.tenant,
            src: src.id,
            dst: dst.id,
            relation,
            directed,
            confidence,
            provenance,
            source_span,
            valid_time,
        })
    }
}
