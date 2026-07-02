//! The search request value objects (pure, self-validating). `tenant_id` is a REQUIRED typed field —
//! an un-tenant-scoped query is unrepresentable. `Limit` is bounded (no unbounded scans). Facets are
//! ORTHOGONAL to `SearchMode`: the filter (if present) is an intersective hard constraint applied in
//! EVERY mode; the mode selects only the RANKER.

use crate::error::DomainError;
use crate::ids::TenantId;

use super::facet::FacetFilter;

/// A validated, non-empty query string (lexical keywords or semantic text).
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct QueryText(String);

impl QueryText {
    /// Construct, rejecting empty/whitespace-only text.
    pub fn new(s: impl Into<String>) -> Result<Self, DomainError> {
        let s = s.into();
        if s.trim().is_empty() {
            return Err(DomainError::EmptyQuery);
        }
        Ok(Self(s))
    }

    /// Borrow the text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A bounded result limit (1..=200) — no unbounded scans.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct Limit(u16);

impl Limit {
    /// The maximum permitted limit.
    pub const MAX: u16 = 200;

    /// Construct, rejecting 0 or `> MAX`.
    pub fn new(n: u16) -> Result<Self, DomainError> {
        if n == 0 || n > Self::MAX {
            return Err(DomainError::InvalidLimit);
        }
        Ok(Self(n))
    }

    /// The limit as `usize`.
    #[must_use]
    pub fn get(&self) -> usize {
        self.0 as usize
    }
}

impl Default for Limit {
    fn default() -> Self {
        Self(50)
    }
}

/// Which retrieval ranker the query uses. Facets constrain the candidate set in EVERY mode; the mode
/// only chooses how the constrained set is ordered.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode {
    /// `ts_rank_cd` lexical order (deterministic, golden-gated).
    Lexical,
    /// Pure facet filter, deterministic total order (confidence DESC, id ASC) — no relevance float.
    Facet,
    /// Lexical + approximate vector, fused by RRF (vector rank is non-gating).
    Hybrid,
}

/// A search request.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SearchQuery {
    /// Owning tenant — REQUIRED (no default, no Option).
    pub tenant_id: TenantId,
    /// Lexical keywords, if any.
    pub text: Option<QueryText>,
    /// Semantic text (embedded live in Hybrid mode), if any.
    pub semantic: Option<QueryText>,
    /// Facet constraints (intersective, every mode).
    pub facets: FacetFilter,
    /// The ranker.
    pub mode: SearchMode,
    /// The bounded result limit.
    pub limit: Limit,
}
