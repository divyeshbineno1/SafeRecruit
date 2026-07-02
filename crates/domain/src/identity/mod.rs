//! Identity resolution — cross-platform entity resolution. Scoring (Fellegi-Sunter), merge routing
//! (exact -> auto, name-only -> never auto), and reversible `same_as` canonicalization.

pub mod merge;
pub mod routing;
pub mod scorer;
