//! Faceted filtering as a pure Specification. A `FacetValue` is the NORMALIZED key only
//! (casefold + trim + whitespace-collapse) — the verbatim display form is carried separately (on the
//! stored row / hit), never inside this key, so write-side and query-side agree byte-for-byte. The
//! filter is OR-within-a-kind, AND-across-kinds. All deterministic; no I/O.

use std::collections::BTreeMap;

/// A facet dimension. Declaration order fixes the `Ord`/serialization order (employer < university <
/// skill), so `facet_counts` / `matched_facets` maps iterate deterministically. Serializes as a plain
/// STRING (not a unit variant) so it is usable as a JSON map key in `facet_counts`/`matched_facets`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum FacetKind {
    /// An employer.
    Employer,
    /// A university / education.
    University,
    /// A skill.
    Skill,
}

impl serde::Serialize for FacetKind {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for FacetKind {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        match s.as_str() {
            "employer" => Ok(FacetKind::Employer),
            "university" => Ok(FacetKind::University),
            "skill" => Ok(FacetKind::Skill),
            other => Err(serde::de::Error::custom(format!(
                "unknown facet kind: {other}"
            ))),
        }
    }
}

impl FacetKind {
    /// The stable string key (matches the SQL `facet_kind` column).
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            FacetKind::Employer => "employer",
            FacetKind::University => "university",
            FacetKind::Skill => "skill",
        }
    }

    /// All kinds in canonical order (for iterating facet counts).
    #[must_use]
    pub fn all() -> [FacetKind; 3] {
        [FacetKind::Employer, FacetKind::University, FacetKind::Skill]
    }
}

/// The NORMALIZED facet token — the map/PK key. Build ONLY via [`normalize_facet`] so the query side
/// and the stored `value_normalized` are byte-identical. `Ord` for stable `BTreeMap` keys.
#[derive(
    Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct FacetValue(String);

impl FacetValue {
    /// Borrow the normalized token.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Deterministic facet normalization: Unicode casefold (`to_lowercase`) + trim + whitespace-collapse.
/// Idempotent (`normalize(normalize(s)) == normalize(s)`) and multibyte-safe (operates on chars, never
/// byte indices), so the SAME fn on the write side (`search_facet.value_normalized`) and the query
/// side (`--employer "Acme"`) produce the same key.
#[must_use]
pub fn normalize_facet(raw: &str) -> FacetValue {
    FacetValue(
        raw.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase(),
    )
}

/// A composable facet predicate set. OR within a kind (employer in {A, B}); AND across kinds
/// (employer-match AND university-match). An empty filter matches everything.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FacetFilter {
    /// Employer alternatives (OR).
    pub employer: Vec<FacetValue>,
    /// University alternatives (OR).
    pub university: Vec<FacetValue>,
    /// Skill alternatives (OR).
    pub skill: Vec<FacetValue>,
}

impl FacetFilter {
    /// Whether the filter constrains nothing (matches all documents).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.employer.is_empty() && self.university.is_empty() && self.skill.is_empty()
    }

    /// The alternatives for a kind.
    #[must_use]
    pub fn values(&self, kind: FacetKind) -> &[FacetValue] {
        match kind {
            FacetKind::Employer => &self.employer,
            FacetKind::University => &self.university,
            FacetKind::Skill => &self.skill,
        }
    }

    /// Does a document's facets satisfy this filter? For each NON-EMPTY kind, at least one of the
    /// filter's alternatives must appear in the document's facets for that kind (OR); every non-empty
    /// kind must be satisfied (AND). An empty filter matches all.
    #[must_use]
    pub fn matches(&self, doc_facets: &BTreeMap<FacetKind, Vec<FacetValue>>) -> bool {
        FacetKind::all().into_iter().all(|kind| {
            let wanted = self.values(kind);
            if wanted.is_empty() {
                return true; // this kind imposes no constraint
            }
            let have = doc_facets.get(&kind).map(Vec::as_slice).unwrap_or(&[]);
            wanted.iter().any(|w| have.contains(w))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_is_casefold_trim_collapse_and_idempotent() {
        let a = normalize_facet("Google  LLC ");
        let b = normalize_facet("google llc");
        let c = normalize_facet("GOOGLE LLC");
        assert_eq!(a, b);
        assert_eq!(b, c);
        assert_eq!(a.as_str(), "google llc");
        // Idempotent.
        assert_eq!(normalize_facet(a.as_str()), a);
    }

    #[test]
    fn normalize_handles_multibyte_without_panic() {
        let v = normalize_facet("  Café  Zürich 😀 ");
        assert_eq!(v.as_str(), "café zürich 😀");
    }

    fn doc(pairs: &[(FacetKind, &str)]) -> BTreeMap<FacetKind, Vec<FacetValue>> {
        let mut m: BTreeMap<FacetKind, Vec<FacetValue>> = BTreeMap::new();
        for (k, v) in pairs {
            m.entry(*k).or_default().push(normalize_facet(v));
        }
        m
    }

    #[test]
    fn empty_filter_matches_all() {
        assert!(FacetFilter::default().matches(&doc(&[])));
        assert!(FacetFilter::default().matches(&doc(&[(FacetKind::Employer, "acme")])));
    }

    #[test]
    fn or_within_kind_and_across_kinds() {
        let f = FacetFilter {
            employer: vec![normalize_facet("Acme"), normalize_facet("Globex")],
            university: vec![normalize_facet("MIT")],
            skill: vec![],
        };
        // employer OR-hit (Globex) AND university-hit (MIT) -> match.
        assert!(f.matches(&doc(&[
            (FacetKind::Employer, "globex"),
            (FacetKind::University, "mit")
        ])));
        // employer-hit but NO university -> AND fails.
        assert!(!f.matches(&doc(&[(FacetKind::Employer, "acme")])));
        // neither employer alternative present -> fails.
        assert!(!f.matches(&doc(&[
            (FacetKind::Employer, "initech"),
            (FacetKind::University, "mit")
        ])));
    }
}
