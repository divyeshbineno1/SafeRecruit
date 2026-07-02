-- Reverse of 0012_report_version.up.sql, in exact reverse order.
DROP POLICY IF EXISTS tenant_iso_report_version ON report_version;
ALTER TABLE report_version NO FORCE ROW LEVEL SECURITY;
ALTER TABLE report_version DISABLE ROW LEVEL SECURITY;
DROP INDEX IF EXISTS report_version_latest;
DROP TABLE IF EXISTS report_version;
