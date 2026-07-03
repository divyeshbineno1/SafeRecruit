//! P3 acquisition fakes: `InMemoryRawStore` (content-addressed, write-once) and
//! `FakeSourceConnector` (a scripted connector). Both satisfy the shared contract suites in
//! `contracts::{raw_store, source_connector}` so the real FsRawStore/PublicWebConnector (slice B)
//! cannot drift from them. The sha256 here is computed with `sha2`, exactly like the real store.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::Mutex;

use application::{AcquisitionError, RawStore, RawStoreError, SourceConnector};
use async_trait::async_trait;
use domain::{
    CaptureMethod, Confidence, Datum, FetchContext, FetchOutcome, FetchTarget,
    FetchUnavailableReason, FullText, Lang, Provenance, RawBlob, RawCapture, RawMeta, RawRef,
    SearchOutcome, SearchQuery, Sha256Digest, SourceAuthority, SourceKind, SourceUrl, Timestamp,
    Unavailable,
};
use sha2::{Digest, Sha256};

/// Compute the sha256 content address of `bytes` (the exact scheme the real FsRawStore uses).
#[must_use]
pub fn sha256_digest(bytes: &[u8]) -> Sha256Digest {
    let mut h = Sha256::new();
    h.update(bytes);
    Sha256Digest::from_bytes(h.finalize().into())
}

/// A stored blob: its bytes + captured content type.
type BlobEntry = (Vec<u8>, Option<String>);

/// An in-memory, content-addressed, write-once `RawStore` reference implementation.
#[derive(Default)]
pub struct InMemoryRawStore {
    blobs: Mutex<BTreeMap<Sha256Digest, BlobEntry>>,
    metas: Mutex<BTreeMap<Sha256Digest, RawMeta>>,
    full_texts: Mutex<BTreeMap<Sha256Digest, FullText>>,
}

impl InMemoryRawStore {
    /// A fresh empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl RawStore for InMemoryRawStore {
    async fn put(&self, bytes: &[u8], meta: &RawMeta) -> Result<RawRef, RawStoreError> {
        let sha = sha256_digest(bytes);
        // write-once: identical bytes are an idempotent no-op, never a rewrite.
        self.blobs
            .lock()
            .unwrap()
            .entry(sha)
            .or_insert_with(|| (bytes.to_vec(), meta.content_type.clone()));
        self.metas
            .lock()
            .unwrap()
            .entry(sha)
            .or_insert_with(|| meta.clone());
        Ok(RawRef {
            sha256: sha,
            bytes_len: bytes.len() as u64,
            content_type: meta.content_type.clone(),
        })
    }

    async fn get(&self, sha: &Sha256Digest) -> Result<Option<RawBlob>, RawStoreError> {
        Ok(self
            .blobs
            .lock()
            .unwrap()
            .get(sha)
            .map(|(bytes, ct)| RawBlob {
                sha256: *sha,
                bytes: bytes.clone(),
                content_type: ct.clone(),
            }))
    }

    async fn has(&self, sha: &Sha256Digest) -> Result<bool, RawStoreError> {
        Ok(self.blobs.lock().unwrap().contains_key(sha))
    }

    async fn put_full_text(&self, ft: &FullText) -> Result<(), RawStoreError> {
        self.full_texts
            .lock()
            .unwrap()
            .entry(ft.raw_sha256)
            .or_insert_with(|| ft.clone());
        Ok(())
    }

    async fn full_text(&self, raw_sha: &Sha256Digest) -> Result<Option<FullText>, RawStoreError> {
        Ok(self.full_texts.lock().unwrap().get(raw_sha).cloned())
    }
}

/// A scripted `SourceConnector`. `fetch` captures the configured body for any target whose URL does
/// NOT contain `"/blocked"`, and returns `Unavailable{RobotsDisallowed}` for one that does — giving
/// the contract both a captured and an unavailable path. `search` returns no candidates but a
/// captured discovery ref (so it is provenance-tagged, never a bare empty).
pub struct FakeSourceConnector {
    store: Arc<dyn RawStore>,
    body: Vec<u8>,
    datums: Vec<Datum>,
}

impl FakeSourceConnector {
    /// Build a fake that captures `body` (+ emits `datums`) via `store`.
    #[must_use]
    pub fn new(store: Arc<dyn RawStore>, body: Vec<u8>, datums: Vec<Datum>) -> Self {
        Self {
            store,
            body,
            datums,
        }
    }

    fn provenance(
        &self,
        ctx: &FetchContext,
        url: &str,
        raw_sha: Option<Sha256Digest>,
    ) -> Provenance {
        Provenance {
            source_id: SourceKind::PublicWeb.source_id(),
            source_url: SourceUrl::new(url).expect("non-empty url"),
            source_authority: SourceAuthority(50),
            captured_at: Timestamp::new(ctx.clock.now()),
            method: CaptureMethod::PublicWebFetch,
            extractor: domain::Extractor {
                name: "fake".to_string(),
                version: domain::ExtractorVersion(1),
            },
            confidence: Confidence::certain(),
            raw_sha256: raw_sha,
            final_url: Some(url.to_string()),
            http_status: Some(if raw_sha.is_some() { 200 } else { 403 }),
            content_type: Some("text/html".to_string()),
        }
    }
}

#[async_trait]
impl SourceConnector for FakeSourceConnector {
    fn source(&self) -> SourceKind {
        SourceKind::PublicWeb
    }

    async fn search(
        &self,
        _query: &SearchQuery,
        ctx: &FetchContext,
    ) -> Result<SearchOutcome, AcquisitionError> {
        let meta = RawMeta {
            content_type: Some("application/json".into()),
            bytes_len: self.body.len() as u64,
            fetched_final_url: "https://searxng.test/search".into(),
            http_status: 200,
            captured_at: Timestamp::new(ctx.clock.now()),
            method: CaptureMethod::PublicWebFetch,
            source_id: SourceKind::PublicWeb.source_id(),
            tenant_id: ctx.tenant_id,
        };
        let raw = self
            .store
            .put(&self.body, &meta)
            .await
            .map_err(|e| AcquisitionError::Transport(e.to_string()))?;
        Ok(SearchOutcome::Candidates(Vec::new(), raw))
    }

    async fn fetch(
        &self,
        target: &FetchTarget,
        ctx: &FetchContext,
    ) -> Result<FetchOutcome, AcquisitionError> {
        if target.url.contains("/blocked") {
            return Ok(FetchOutcome::Unavailable(Unavailable {
                reason: FetchUnavailableReason::RobotsDisallowed {
                    robots_url: "https://blocked.test/robots.txt".into(),
                    matched_agent: "*".into(),
                },
                provenance: self.provenance(ctx, &target.url, None),
                retryable: false,
            }));
        }
        let meta = RawMeta {
            content_type: Some("text/html".into()),
            bytes_len: self.body.len() as u64,
            fetched_final_url: target.url.clone(),
            http_status: 200,
            captured_at: Timestamp::new(ctx.clock.now()),
            method: CaptureMethod::PublicWebFetch,
            source_id: SourceKind::PublicWeb.source_id(),
            tenant_id: ctx.tenant_id,
        };
        let raw = self
            .store
            .put(&self.body, &meta)
            .await
            .map_err(|e| AcquisitionError::Transport(e.to_string()))?;
        let text = String::from_utf8_lossy(&self.body).to_string();
        let full_text = FullText {
            raw_sha256: raw.sha256,
            full_text_sha256: sha256_digest(text.as_bytes()),
            byte_len: text.len() as u64,
            lang: Some(Lang("en".into())),
            full_text: text,
        };
        self.store
            .put_full_text(&full_text)
            .await
            .map_err(|e| AcquisitionError::Transport(e.to_string()))?;
        Ok(FetchOutcome::Captured(RawCapture {
            provenance: self.provenance(ctx, &target.url, Some(raw.sha256)),
            raw,
            full_text,
            datums: self.datums.clone(),
        }))
    }
}

/// One scripted fetch target.
#[derive(Clone)]
pub enum ScriptedPage {
    /// A 200 capture of this body.
    Body(Vec<u8>),
    /// An explicit unavailability.
    Unavailable(FetchUnavailableReason),
}

/// A candidate script row: `(display, url, confidence)`.
pub type CandidateSpec = (String, String, f64);

/// A fully-scripted `SourceConnector` for the LIVE scan path: `search` answers from a
/// name→candidates table (casefolded), `fetch` from a url→page table. Deterministic under the
/// injected ctx seams; everything captured lands in the shared `RawStore` (provenance-tagged).
pub struct ScriptedConnector {
    store: Arc<dyn RawStore>,
    candidates: BTreeMap<String, Vec<CandidateSpec>>,
    pages: BTreeMap<String, ScriptedPage>,
    search_unavailable: Option<FetchUnavailableReason>,
}

impl ScriptedConnector {
    /// An empty script (no candidates anywhere, every fetch a 404).
    #[must_use]
    pub fn new(store: Arc<dyn RawStore>) -> Self {
        Self {
            store,
            candidates: BTreeMap::new(),
            pages: BTreeMap::new(),
            search_unavailable: None,
        }
    }

    /// Script the candidates returned for a (casefolded) name.
    #[must_use]
    pub fn with_candidates(mut self, name: &str, candidates: Vec<CandidateSpec>) -> Self {
        self.candidates.insert(casefold(name), candidates);
        self
    }

    /// Script one fetch target.
    #[must_use]
    pub fn with_page(mut self, url: &str, page: ScriptedPage) -> Self {
        self.pages.insert(url.to_string(), page);
        self
    }

    /// Force EVERY discovery to be unavailable (the `SourceUnavailable` terminal path).
    #[must_use]
    pub fn with_search_unavailable(mut self, reason: FetchUnavailableReason) -> Self {
        self.search_unavailable = Some(reason);
        self
    }

    fn provenance(
        &self,
        ctx: &FetchContext,
        url: &str,
        raw_sha: Option<Sha256Digest>,
    ) -> Provenance {
        Provenance {
            source_id: SourceKind::PublicWeb.source_id(),
            source_url: SourceUrl::new(url).expect("non-empty url"),
            source_authority: SourceAuthority(50),
            captured_at: Timestamp::new(ctx.clock.now()),
            method: CaptureMethod::PublicWebFetch,
            extractor: domain::Extractor {
                name: "scripted".to_string(),
                version: domain::ExtractorVersion(1),
            },
            confidence: Confidence::certain(),
            raw_sha256: raw_sha,
            final_url: Some(url.to_string()),
            http_status: Some(if raw_sha.is_some() { 200 } else { 503 }),
            content_type: Some("text/html".to_string()),
        }
    }

    async fn put(
        &self,
        bytes: &[u8],
        url: &str,
        ctx: &FetchContext,
        content_type: &str,
    ) -> Result<RawRef, AcquisitionError> {
        let meta = RawMeta {
            content_type: Some(content_type.into()),
            bytes_len: bytes.len() as u64,
            fetched_final_url: url.to_string(),
            http_status: 200,
            captured_at: Timestamp::new(ctx.clock.now()),
            method: CaptureMethod::PublicWebFetch,
            source_id: SourceKind::PublicWeb.source_id(),
            tenant_id: ctx.tenant_id,
        };
        self.store
            .put(bytes, &meta)
            .await
            .map_err(|e| AcquisitionError::Transport(e.to_string()))
    }
}

fn casefold(s: &str) -> String {
    s.trim().to_lowercase()
}

#[async_trait]
impl SourceConnector for ScriptedConnector {
    fn source(&self) -> SourceKind {
        SourceKind::PublicWeb
    }

    async fn search(
        &self,
        query: &SearchQuery,
        ctx: &FetchContext,
    ) -> Result<SearchOutcome, AcquisitionError> {
        if let Some(reason) = &self.search_unavailable {
            return Ok(SearchOutcome::Unavailable(Unavailable {
                reason: reason.clone(),
                provenance: self.provenance(ctx, "https://searxng.test/search", None),
                retryable: true,
            }));
        }
        let specs = self
            .candidates
            .get(&casefold(query.name.as_str()))
            .cloned()
            .unwrap_or_default();
        let raw = self
            .put(
                b"{\"results\":[]}",
                "https://searxng.test/search",
                ctx,
                "application/json",
            )
            .await?;
        let candidates = specs
            .into_iter()
            .map(|(display, url, conf)| {
                // The discovery evidence carries the MATCH confidence, not blanket certainty.
                let mut provenance = self.provenance(ctx, &url, Some(raw.sha256));
                provenance.confidence = Confidence::clamp(conf);
                domain::IdentityCandidate {
                    display,
                    platform: domain::Platform::PublicWeb,
                    handle: None,
                    provenance,
                    url,
                    summary: None,
                    confidence: Confidence::clamp(conf),
                }
            })
            .collect();
        Ok(SearchOutcome::Candidates(candidates, raw))
    }

    async fn fetch(
        &self,
        target: &FetchTarget,
        ctx: &FetchContext,
    ) -> Result<FetchOutcome, AcquisitionError> {
        match self.pages.get(&target.url) {
            Some(ScriptedPage::Body(bytes)) => {
                let raw = self.put(bytes, &target.url, ctx, "text/html").await?;
                let text = String::from_utf8_lossy(bytes).to_string();
                let full_text = FullText {
                    raw_sha256: raw.sha256,
                    full_text_sha256: sha256_digest(text.as_bytes()),
                    byte_len: text.len() as u64,
                    lang: Some(Lang("en".into())),
                    full_text: text,
                };
                self.store
                    .put_full_text(&full_text)
                    .await
                    .map_err(|e| AcquisitionError::Transport(e.to_string()))?;
                Ok(FetchOutcome::Captured(RawCapture {
                    provenance: self.provenance(ctx, &target.url, Some(raw.sha256)),
                    raw,
                    full_text,
                    datums: Vec::new(),
                }))
            }
            Some(ScriptedPage::Unavailable(reason)) => Ok(FetchOutcome::Unavailable(Unavailable {
                reason: reason.clone(),
                provenance: self.provenance(ctx, &target.url, None),
                retryable: false,
            })),
            None => Ok(FetchOutcome::Unavailable(Unavailable {
                reason: FetchUnavailableReason::HttpStatus { status: 404 },
                provenance: self.provenance(ctx, &target.url, None),
                retryable: false,
            })),
        }
    }
}
