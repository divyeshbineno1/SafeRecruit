-- P6: the durable, tenant-scoped scan record (NEW IN P6; P2 shipped neither this port nor table).
-- Two-phase lifecycle: inserted `running` at POST /scans, flipped `stopped` (with the event-level
-- ScanStopReason as jsonb) when the frontier terminates. Backs GET-graph readiness, GET /scans
-- (list), and cross-tenant 404-by-existence. `created_at` + `snapshot_at_seq` come from the injected
-- Clock / the terminal event seq, never DB now().
CREATE TABLE scan (
    tenant_id       uuid        NOT NULL,
    id              uuid        NOT NULL,
    name            text        NOT NULL,
    root_person_id  uuid        NOT NULL,   -- the candidate node the frontier seeded from (GET /graph root)
    depth           integer     NOT NULL,
    sources         text[]      NOT NULL,
    status          text        NOT NULL CHECK (status IN ('running', 'stopped')),
    stopped_reason  jsonb,                    -- serialized ScanStopReason; NULL while running
    snapshot_at_seq bigint      NOT NULL DEFAULT 0,
    created_at      timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, id)
);

-- Newest-first keyset paging for GET /scans (WHERE (created_at, id) < cursor ORDER BY DESC).
CREATE INDEX scan_by_created ON scan (tenant_id, created_at DESC, id DESC);

ALTER TABLE scan ENABLE ROW LEVEL SECURITY;
ALTER TABLE scan FORCE  ROW LEVEL SECURITY;
CREATE POLICY tenant_iso_scan ON scan
    USING (tenant_id = current_setting('app.tenant', true)::uuid);
