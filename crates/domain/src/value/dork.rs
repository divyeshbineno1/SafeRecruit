//! `DorkSpec` — a deterministic Google-dork query builder. `render()` is order-preserving and
//! stable (a `Vec`, never a set), so the SearXNG request string is byte-identical across runs and
//! the cassette re-parse is reproducible.

/// One dork term.
#[derive(Clone, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DorkTerm {
    /// A quoted exact phrase: `"ada lovelace"`.
    Exact(String),
    /// `site:linkedin.com`.
    Site(String),
    /// `inurl:in`.
    InUrl(String),
    /// `intitle:profile`.
    InTitle(String),
    /// `filetype:pdf`.
    FileType(String),
    /// A parenthesized OR group: `(a OR b)`.
    Any(Vec<DorkTerm>),
    /// A negated term: `-satire`.
    Not(Box<DorkTerm>),
    /// A bare word.
    Word(String),
}

/// Strip characters that would break the dork grammar (`"`, `(`, `)`) from a leaf term so `render`
/// is always well-formed regardless of term content. Deterministic; everything else is verbatim.
/// (Term strings are adapter-constructed from structured data, but a stray operator char must never
/// produce an unbalanced query.)
fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '"' | '(' | ')'))
        .collect()
}

impl DorkTerm {
    fn render(&self) -> String {
        match self {
            Self::Exact(s) => format!("\"{}\"", clean(s)),
            Self::Site(s) => format!("site:{}", clean(s)),
            Self::InUrl(s) => format!("inurl:{}", clean(s)),
            Self::InTitle(s) => format!("intitle:{}", clean(s)),
            Self::FileType(s) => format!("filetype:{}", clean(s)),
            Self::Word(s) => clean(s),
            Self::Not(inner) => format!("-{}", inner.render()),
            Self::Any(terms) => {
                let inner = terms
                    .iter()
                    .map(DorkTerm::render)
                    .collect::<Vec<_>>()
                    .join(" OR ");
                format!("({inner})")
            }
        }
    }
}

/// An ordered list of dork terms.
#[derive(Clone, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct DorkSpec {
    /// The terms, in render order.
    pub terms: Vec<DorkTerm>,
}

impl DorkSpec {
    /// Build from terms.
    #[must_use]
    pub fn new(terms: Vec<DorkTerm>) -> Self {
        Self { terms }
    }

    /// Render to a canonical, space-joined query string (stable, order-preserving).
    #[must_use]
    pub fn render(&self) -> String {
        self.terms
            .iter()
            .map(DorkTerm::render)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_canonical_and_stable() {
        let spec = DorkSpec::new(vec![
            DorkTerm::Exact("ada lovelace".into()),
            DorkTerm::Site("linkedin.com".into()),
            DorkTerm::Any(vec![
                DorkTerm::InTitle("profile".into()),
                DorkTerm::InUrl("in".into()),
            ]),
            DorkTerm::Not(Box::new(DorkTerm::Word("satire".into()))),
        ]);
        assert_eq!(
            spec.render(),
            "\"ada lovelace\" site:linkedin.com (intitle:profile OR inurl:in) -satire"
        );
        // Idempotent.
        assert_eq!(spec.render(), spec.render());
    }

    #[test]
    fn empty_renders_empty() {
        assert_eq!(DorkSpec::default().render(), "");
    }

    #[test]
    fn grammar_breaking_chars_are_stripped_not_left_unbalanced() {
        // Embedded quotes/parens must never produce an unbalanced query.
        let spec = DorkSpec::new(vec![
            DorkTerm::Exact("foo\"bar".into()),
            DorkTerm::Any(vec![
                DorkTerm::Word("a)".into()),
                DorkTerm::Word("b".into()),
            ]),
        ]);
        assert_eq!(spec.render(), "\"foobar\" (a OR b)");
    }
}
