-- One current golden belief per (tenant, subject, predicate) valid-time slice. Scoped to
-- `tx_to='infinity' AND is_current` so competing survivorship CANDIDATES can coexist while exactly
-- one is flagged current (a deliberate tightening of ARCHITECTURE §4's `tx_to='infinity'`-only text).
ALTER TABLE assertion
    ADD CONSTRAINT assertion_one_current_golden
    EXCLUDE USING gist (
        tenant_id    WITH =,
        subject_kind WITH =,
        subject_id   WITH =,
        predicate    WITH =,
        tstzrange(valid_from, valid_to) WITH &&
    ) WHERE (tx_to = 'infinity' AND is_current);

CREATE INDEX assertion_edge_src_idx ON assertion (tenant_id, edge_src)
    WHERE subject_kind = 'edge' AND is_current AND tx_to = 'infinity';
CREATE INDEX assertion_edge_dst_idx ON assertion (tenant_id, edge_dst)
    WHERE subject_kind = 'edge' AND is_current AND tx_to = 'infinity';
CREATE INDEX assertion_subject_idx ON assertion (tenant_id, subject_kind, subject_id, predicate)
    WHERE tx_to = 'infinity';
CREATE INDEX assertion_sameas_idx ON assertion (tenant_id, edge_src, edge_dst)
    WHERE relation = 'same_as' AND tx_to = 'infinity';
CREATE INDEX assertion_source_idx ON assertion (tenant_id, source_id);
CREATE INDEX assertion_asof_idx ON assertion (tenant_id, subject_id, tx_from, tx_to);
