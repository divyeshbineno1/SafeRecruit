-- Defense-in-depth tenant isolation: RLS on every tenant table, complementing the repo-owned
-- TenantId argument + explicit WHERE predicates. The repo runs `SET LOCAL app.tenant = $1` per
-- unit-of-work; a forgotten WHERE cannot leak across tenants. `current_setting(..., true)` returns
-- NULL (rather than erroring) when the GUC is unset, so migrations/superuser paths still function.
-- ENABLE alone exempts the TABLE OWNER (the app connects as the owner role), making RLS a silent
-- no-op; FORCE subjects the owner to the policies too, so the belt actually holds.
ALTER TABLE assertion  ENABLE ROW LEVEL SECURITY;
ALTER TABLE assertion  FORCE  ROW LEVEL SECURITY;
ALTER TABLE source     ENABLE ROW LEVEL SECURITY;
ALTER TABLE source     FORCE  ROW LEVEL SECURITY;
ALTER TABLE access_log ENABLE ROW LEVEL SECURITY;
ALTER TABLE access_log FORCE  ROW LEVEL SECURITY;

CREATE POLICY tenant_iso_assertion ON assertion
    USING (tenant_id = current_setting('app.tenant', true)::uuid);
CREATE POLICY tenant_iso_source ON source
    USING (tenant_id = current_setting('app.tenant', true)::uuid);
CREATE POLICY tenant_iso_access_log ON access_log
    USING (tenant_id = current_setting('app.tenant', true)::uuid);
