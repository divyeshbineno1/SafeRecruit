DROP INDEX IF EXISTS assertion_asof_idx;
DROP INDEX IF EXISTS assertion_source_idx;
DROP INDEX IF EXISTS assertion_sameas_idx;
DROP INDEX IF EXISTS assertion_subject_idx;
DROP INDEX IF EXISTS assertion_edge_dst_idx;
DROP INDEX IF EXISTS assertion_edge_src_idx;
ALTER TABLE assertion DROP CONSTRAINT IF EXISTS assertion_one_current_golden;
