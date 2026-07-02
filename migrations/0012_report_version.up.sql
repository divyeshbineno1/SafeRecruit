-- P6: the versioned rendered-report snapshot (NEW IN P6; P2 shipped neither this port nor table).
-- Append-only: a new render is a new (scan, person, version). Backs the ReportReady event +
-- the green ring (exists) + GET /scans/{id}/persons/{pid}/report (latest). `rendered_json` is the
-- byte-stable projection of the person's golden datums; `created_at` comes from the injected Clock.
CREATE TABLE report_version (
    tenant_id     uuid        NOT NULL,
    report_id     uuid        NOT NULL,
    scan_id       uuid        NOT NULL,
    person_id     uuid        NOT NULL,
    version       integer     NOT NULL,
    rendered_json jsonb       NOT NULL,
    created_at    timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, report_id),
    UNIQUE (tenant_id, scan_id, person_id, version)
);

-- latest(scan, person) = ORDER BY version DESC LIMIT 1 (the green-ring + report route).
CREATE INDEX report_version_latest ON report_version (tenant_id, scan_id, person_id, version DESC);

ALTER TABLE report_version ENABLE ROW LEVEL SECURITY;
ALTER TABLE report_version FORCE  ROW LEVEL SECURITY;
CREATE POLICY tenant_iso_report_version ON report_version
    USING (tenant_id = current_setting('app.tenant', true)::uuid);
