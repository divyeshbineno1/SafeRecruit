-- Reverse of 0011_scan.up.sql, in exact reverse order.
DROP POLICY IF EXISTS tenant_iso_scan ON scan;
ALTER TABLE scan NO FORCE ROW LEVEL SECURITY;
ALTER TABLE scan DISABLE ROW LEVEL SECURITY;
DROP INDEX IF EXISTS scan_by_created;
DROP TABLE IF EXISTS scan;
