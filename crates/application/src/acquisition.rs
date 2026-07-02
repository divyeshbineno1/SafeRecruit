//! The acquisition use-case: drive a `SourceConnector` registry through discovery -> fetch and
//! collect a serializable `ScanReport`. Pure orchestration over the ports (no infra), so it is
//! deterministic under injected `Clock`/`IdGenerator` and golden-snapshottable. This is the P3
//! headless slice the CLI/API render; the full recursive frontier is P6.

use std::sync::Arc;

use domain::{
    Datum, FetchContext, FetchOutcome, FetchTarget, FetchUnavailableReason, IdentityCandidate,
    Provenance, ScanId, SearchOutcome, SearchQuery, Sha256Digest, SourceKind,
};

use crate::ports::{AcquisitionError, SourceConnector};

/// A captured page (trimmed: the full_text blob stays in the RawStore, addressed by `raw_sha256`).
#[derive(Debug, Clone, serde::Serialize)]
pub struct CaptureSummary {
    /// The final URL after redirects.
    pub final_url: String,
    /// Content address of the raw blob.
    pub raw_sha256: Sha256Digest,
    /// Extracted datums (provenance + confidence populated).
    pub datums: Vec<Datum>,
}

/// An unavailable source — absence is explicit, never omitted.
#[derive(Debug, Clone, serde::Serialize)]
pub struct UnavailableSummary {
    /// The target URL (or discovery source).
    pub url: String,
    /// Why it was unavailable.
    pub reason: FetchUnavailableReason,
    /// Recording seam.
    pub provenance: Provenance,
}

/// The headless acquisition result (a forward-compatible subset of the canonical scan-graph JSON).
#[derive(Debug, Clone, serde::Serialize)]
pub struct ScanReport {
    /// The scan session id.
    pub scan_id: ScanId,
    /// The queried name.
    pub name: String,
    /// Discovered candidates.
    pub candidates: Vec<IdentityCandidate>,
    /// Captured pages.
    pub captures: Vec<CaptureSummary>,
    /// Explicit unavailable sources (blocked/empty/throttled/...).
    pub unavailable: Vec<UnavailableSummary>,
    /// Terminal reason (P3 is a single non-recursive pass: `completed`).
    pub stopped: String,
}

/// Run a depth-0 public-web acquisition: discover candidates, then politely fetch up to
/// `max_candidates` of them. Absence at any step is recorded, never dropped.
pub async fn run_scan(
    connectors: &[Arc<dyn SourceConnector>],
    query: &SearchQuery,
    ctx: &FetchContext,
    max_candidates: usize,
) -> Result<ScanReport, AcquisitionError> {
    let connector = connectors
        .iter()
        .find(|c| c.source() == SourceKind::PublicWeb)
        .ok_or_else(|| {
            AcquisitionError::Misconfigured("no public_web connector registered".into())
        })?;

    let mut candidates = Vec::new();
    let mut unavailable = Vec::new();

    match connector.search(query, ctx).await? {
        SearchOutcome::Candidates(cs, _raw) => candidates = cs,
        SearchOutcome::Unavailable(u) => unavailable.push(UnavailableSummary {
            url: "discovery".to_string(),
            reason: u.reason,
            provenance: u.provenance,
        }),
    }

    let mut captures = Vec::new();
    for candidate in candidates.iter().take(max_candidates) {
        let target = FetchTarget {
            url: candidate.url.clone(),
            identity: None,
        };
        match connector.fetch(&target, ctx).await? {
            FetchOutcome::Captured(cap) => captures.push(CaptureSummary {
                final_url: cap.provenance.final_url.clone().unwrap_or_default(),
                raw_sha256: cap.raw.sha256,
                datums: cap.datums,
            }),
            FetchOutcome::Unavailable(u) => unavailable.push(UnavailableSummary {
                url: candidate.url.clone(),
                reason: u.reason,
                provenance: u.provenance,
            }),
        }
    }

    Ok(ScanReport {
        scan_id: ctx.scan_id,
        name: query.name.as_str().to_string(),
        candidates,
        captures,
        unavailable,
        stopped: "completed".to_string(),
    })
}
