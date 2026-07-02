//! Reciprocal Rank Fusion — the determinism heart of hybrid search. Fuses RANK POSITIONS (integers),
//! never raw engine scores (which are not portable across Postgres/tantivy/PG-patch/libm), so the
//! output order is byte-identical for identical rank-lists + a fixed `k`. Per-id contributions are
//! accumulated in a `BTreeMap<RankSignal, u32>` and summed in FIXED signal order, so the f64 score is
//! reproducible AND the result is permutation-invariant across the input lists. The vector list that
//! feeds this may be approximate, but the fusion itself is exact + gated.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use super::ids::CanonicalPersonId;

/// The injected fixed RRF constant (default 60). Larger `k` flattens the rank-weighting.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct RrfK(pub u32);

impl Default for RrfK {
    fn default() -> Self {
        Self(60)
    }
}

/// A retrieval signal. `Ord` (Lexical < Vector) fixes the summation order so the fused score's bit
/// pattern is reproducible regardless of the order the lists were supplied in.
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum RankSignal {
    /// Lexical (tsvector / BM25).
    Lexical,
    /// Semantic (HNSW ANN) — approximate.
    Vector,
}

/// A 1-based ranked item from one signal.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct RankedItem {
    /// The candidate.
    pub id: CanonicalPersonId,
    /// Its 1-based rank in this signal's list.
    pub rank: u32,
}

/// One signal's ranked list.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RankedList {
    /// Which signal produced it.
    pub signal: RankSignal,
    /// The 1-based ranked items.
    pub items: Vec<RankedItem>,
}

/// A total-ordered f64 wrapper (via `total_cmp`) so fused hits sort deterministically.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct OrderedScore(pub f64);

impl PartialEq for OrderedScore {
    fn eq(&self, o: &Self) -> bool {
        self.0.total_cmp(&o.0) == Ordering::Equal
    }
}
impl Eq for OrderedScore {}
impl PartialOrd for OrderedScore {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for OrderedScore {
    fn cmp(&self, o: &Self) -> Ordering {
        self.0.total_cmp(&o.0)
    }
}

/// A fused result: the candidate, its RRF score, and its per-signal rank contributions.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FusedHit {
    /// The candidate.
    pub id: CanonicalPersonId,
    /// The RRF score (total-ordered; NEVER snapshotted — the golden gates on `fused_rank` position).
    pub rrf_score: OrderedScore,
    /// Rank per contributing signal (BTreeMap: deterministic iteration).
    pub contributions: BTreeMap<RankSignal, u32>,
}

/// Fuse ranked lists by RRF: `score(d) = Σ_signals 1/(k + rank_signal(d))`, sorted by
/// `(score DESC, id ASC)`. Pure + deterministic + permutation-invariant across `lists`.
#[must_use]
pub fn rrf_fuse(lists: &[RankedList], k: RrfK) -> Vec<FusedHit> {
    // Per-id contributions keyed by signal — order-insensitive to the input list order.
    let mut contrib: BTreeMap<CanonicalPersonId, BTreeMap<RankSignal, u32>> = BTreeMap::new();
    for list in lists {
        for item in &list.items {
            // A signal appearing twice for one id keeps the BETTER (lower) rank — defensive; a
            // well-formed list has unique ids so this is a no-op on real input.
            contrib
                .entry(item.id)
                .or_default()
                .entry(list.signal)
                .and_modify(|r| *r = (*r).min(item.rank))
                .or_insert(item.rank);
        }
    }

    let kf = f64::from(k.0);
    let mut hits: Vec<FusedHit> = contrib
        .into_iter()
        .map(|(id, sig_ranks)| {
            // Sum in BTreeMap (signal Ord) order via an explicit fold — no fma contraction, so the
            // f64 bit pattern is reproducible on any target.
            let mut score = 0.0_f64;
            for &rank in sig_ranks.values() {
                score += 1.0 / (kf + f64::from(rank));
            }
            FusedHit {
                id,
                rrf_score: OrderedScore(score),
                contributions: sig_ranks,
            }
        })
        .collect();

    // Total order: score DESC, then id ASC (lowest canonical UUIDv7). Distinct ids => no ties.
    hits.sort_by(|a, b| b.rrf_score.cmp(&a.rrf_score).then_with(|| a.id.cmp(&b.id)));
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PersonId;

    fn id(n: u128) -> CanonicalPersonId {
        CanonicalPersonId(PersonId(uuid::Uuid::from_u128(n)))
    }
    fn list(signal: RankSignal, ids: &[(u128, u32)]) -> RankedList {
        RankedList {
            signal,
            items: ids
                .iter()
                .map(|&(i, r)| RankedItem { id: id(i), rank: r })
                .collect(),
        }
    }

    #[test]
    fn single_list_preserves_rank_order() {
        let l = list(RankSignal::Lexical, &[(1, 1), (2, 2), (3, 3)]);
        let fused = rrf_fuse(&[l], RrfK(60));
        let order: Vec<u128> = fused.iter().map(|h| h.id.as_uuid().as_u128()).collect();
        assert_eq!(order, vec![1, 2, 3]);
    }

    #[test]
    fn item_ranked_high_in_both_lists_wins() {
        // id 2 is rank 1 in vector but 3 in lexical; id 1 is rank 1 lexical, absent in vector.
        let lex = list(RankSignal::Lexical, &[(1, 1), (3, 2), (2, 3)]);
        let vec_ = list(RankSignal::Vector, &[(2, 1), (3, 2)]);
        let fused = rrf_fuse(&[lex, vec_], RrfK(60));
        // id 3 (2+2) and id 2 (3+1) both appear twice; id 1 once. The double-signal items outrank.
        let top2: Vec<u128> = fused
            .iter()
            .take(2)
            .map(|h| h.id.as_uuid().as_u128())
            .collect();
        assert!(
            top2.contains(&2) && top2.contains(&3),
            "cross-signal items rank above single: {top2:?}"
        );
    }

    #[test]
    fn permutation_invariant_across_lists() {
        let lex = list(RankSignal::Lexical, &[(1, 1), (2, 2)]);
        let vec_ = list(RankSignal::Vector, &[(2, 1), (1, 2)]);
        let ab = rrf_fuse(&[lex.clone(), vec_.clone()], RrfK(60));
        let ba = rrf_fuse(&[vec_, lex], RrfK(60));
        assert_eq!(ab, ba, "RRF is order-insensitive across input lists");
    }

    #[test]
    fn tie_breaks_by_canonical_id_ascending() {
        // Two items with identical (rank in the same-shaped lists) => equal score => id ASC.
        let lex = list(RankSignal::Lexical, &[(9, 1), (2, 1)]); // both rank 1 (degenerate) -> equal score
        let fused = rrf_fuse(&[lex], RrfK(60));
        let order: Vec<u128> = fused.iter().map(|h| h.id.as_uuid().as_u128()).collect();
        assert_eq!(order, vec![2, 9], "equal score -> lowest id first");
    }

    #[test]
    fn contributions_are_recorded_per_signal() {
        let lex = list(RankSignal::Lexical, &[(1, 2)]);
        let vec_ = list(RankSignal::Vector, &[(1, 5)]);
        let fused = rrf_fuse(&[lex, vec_], RrfK(60));
        let h = &fused[0];
        assert_eq!(h.contributions.get(&RankSignal::Lexical), Some(&2));
        assert_eq!(h.contributions.get(&RankSignal::Vector), Some(&5));
    }
}
