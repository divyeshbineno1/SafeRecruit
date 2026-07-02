//! `ReportService` — renders a materialized person's golden datums into a byte-stable `rendered_json`
//! and persists a versioned `ReportVersion` (append-only). This IS the source of the `ReportReady`
//! event's `{report_id, version}` and the green ring (`ReportRepo::exists`): readiness is a persisted
//! `report_version` row, NOT raw golden/extraction presence. Deterministic under injected
//! `Clock`/`IdGenerator`.

use std::sync::Arc;

use domain::{Clock, IdGenerator, PersonId, ReportId, ScanId, TenantId, Timestamp};

use crate::contract::graph::{ReportRef, project_datums};
use crate::error::RepoError;
use crate::ports::person_graph::GoldenDatum;
use crate::ports::report_repo::{ReportRepo, ReportVersion};

/// The byte-stable rendered report body persisted as `rendered_json`.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RenderedReport {
    /// The person the report is for.
    pub person_id: PersonId,
    /// The golden display name, if any.
    pub display: Option<String>,
    /// The person's golden datums (provenance + confidence on each), sorted, byte-stable.
    pub data: Vec<crate::contract::graph::DatumContract>,
}

/// The report-render use-case.
pub struct ReportService {
    reports: Arc<dyn ReportRepo>,
    ids: Arc<dyn IdGenerator>,
    clock: Arc<dyn Clock>,
}

impl ReportService {
    /// Wire the service from injected seams.
    #[must_use]
    pub fn new(
        reports: Arc<dyn ReportRepo>,
        ids: Arc<dyn IdGenerator>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            reports,
            ids,
            clock,
        }
    }

    /// Render + persist a report version for `person` and return its `{report_id, version}`. The
    /// version is `latest + 1` (append-only). An empty `golden` still produces a report (an
    /// empty-but-annotated body) — absence is explicit, never a silent skip.
    pub async fn render(
        &self,
        tenant: TenantId,
        scan: ScanId,
        person: PersonId,
        display: Option<&str>,
        golden: &[GoldenDatum],
    ) -> Result<ReportRef, RepoError> {
        let body = RenderedReport {
            person_id: person,
            display: display.map(str::to_string),
            data: project_datums(golden),
        };
        let rendered_json =
            serde_json::to_value(&body).map_err(|e| RepoError::Mapping(e.to_string()))?;

        let version = self
            .reports
            .latest(tenant, scan, person)
            .await?
            .map_or(1, |prev| prev.version + 1);
        let report_id = ReportId(self.ids.next_id());
        self.reports
            .put(&ReportVersion {
                report_id,
                tenant,
                scan_id: scan,
                person_id: person,
                version,
                rendered_json,
                created_at: Timestamp::new(self.clock.now()),
            })
            .await?;
        Ok(ReportRef { report_id, version })
    }

    /// The full latest persisted report version for `(scan, person)` (backs the report route body).
    pub async fn latest(
        &self,
        tenant: TenantId,
        scan: ScanId,
        person: PersonId,
    ) -> Result<Option<ReportVersion>, RepoError> {
        self.reports.latest(tenant, scan, person).await
    }

    /// The latest persisted report ref for `(scan, person)`, if any (the green-ring signal used by
    /// the graph renderer). `None` == not materialized == a boundary node.
    pub async fn latest_ref(
        &self,
        tenant: TenantId,
        scan: ScanId,
        person: PersonId,
    ) -> Result<Option<ReportRef>, RepoError> {
        Ok(self
            .reports
            .latest(tenant, scan, person)
            .await?
            .map(|r| ReportRef {
                report_id: r.report_id,
                version: r.version,
            }))
    }
}
