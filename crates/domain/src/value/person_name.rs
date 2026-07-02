//! The query-side newtypes P1 did not define: a validated `PersonName` and free-form `Hints`
//! (disambiguators). Frozen, serde-roundtrippable.

use crate::error::DomainError;

/// A non-empty candidate name to search for.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize)]
pub struct PersonName(String);

impl PersonName {
    /// Construct, rejecting empty/whitespace-only input.
    pub fn new(name: impl Into<String>) -> Result<Self, DomainError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(DomainError::InvalidPersonName);
        }
        Ok(Self(name))
    }

    /// The underlying string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Optional disambiguators that narrow discovery. All fields optional; order-stable.
#[derive(Clone, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Hints {
    /// Alternate names / known aliases.
    pub aliases: Vec<String>,
    /// A known employer.
    pub employer: Option<String>,
    /// A known location.
    pub location: Option<String>,
    /// A known school/university.
    pub education: Option<String>,
    /// Free-form disambiguating keywords.
    pub keywords: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_blank_name() {
        assert!(PersonName::new("   ").is_err());
        assert_eq!(
            PersonName::new("Ada Lovelace").unwrap().as_str(),
            "Ada Lovelace"
        );
    }
}
