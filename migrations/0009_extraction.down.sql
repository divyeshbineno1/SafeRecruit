DROP POLICY IF EXISTS tenant_iso_residual_span ON residual_span;
DROP POLICY IF EXISTS tenant_iso_extraction_run ON extraction_run;
ALTER TABLE residual_span  NO FORCE ROW LEVEL SECURITY;
ALTER TABLE residual_span  DISABLE ROW LEVEL SECURITY;
ALTER TABLE extraction_run NO FORCE ROW LEVEL SECURITY;
ALTER TABLE extraction_run DISABLE ROW LEVEL SECURITY;
DROP INDEX IF EXISTS residual_span_tenant_idx;
DROP INDEX IF EXISTS assertion_run_idx;
ALTER TABLE assertion
    DROP COLUMN IF EXISTS span_verdict,
    DROP COLUMN IF EXISTS source_span_json,
    DROP COLUMN IF EXISTS run_id;
DROP TABLE IF EXISTS residual_span;
DROP TABLE IF EXISTS extraction_run;
