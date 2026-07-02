-- P4 LLM extraction. An `extraction_run` is a versioned, re-runnable PROJECTION over immutable raw:
-- keyed by content+prompt+schema+model hashes so a re-run with an identical key is idempotent and a
-- version bump supersedes prior beliefs via the assertion ledger's tx_to (never a destructive edit).
-- drift_key is a SINGLE sha256 computed in RUST (not a pgcrypto trigger — hashing lives in adapters,
-- like Sha256Digest) over raw||full_text||prompt||schema||COALESCE(model_version,'<none>'); the
-- COALESCE folds a NULL model_version (reasoning models emit none) to a sentinel BEFORE hashing, so a
-- plain `UNIQUE(tenant_id, drift_key)` dedupes — a bare multi-column UNIQUE over the raw hashes would
-- treat every NULL model_version as DISTINCT and silently break idempotency for gpt-5.x runs.
CREATE TABLE extraction_run (
    run_id                 uuid NOT NULL,
    tenant_id              uuid NOT NULL,
    source_id              uuid NOT NULL REFERENCES source (source_id),
    raw_sha256             bytea NOT NULL,          -- content-addressed raw blob (P3 RawStore)
    full_text_sha256       bytea NOT NULL,          -- normalized byte-offset projection the spans index
    model                  text NOT NULL,           -- deployment model family ('gpt-5.4','gpt-4.1',...)
    model_version          text,                    -- NULLABLE: reasoning models don't return one
    system_fingerprint     text,                    -- NULLABLE: reasoning models emit system_fingerprint:null
    prompt_id              text NOT NULL,
    prompt_sha256          bytea NOT NULL,
    schema_version         text NOT NULL,
    schema_sha256          bytea NOT NULL,
    api_version            text NOT NULL,
    deployment             text NOT NULL,
    reasoning_effort       text NOT NULL,           -- 'low'|'medium'|'high'
    verbosity              text NOT NULL,
    chars_total            bigint NOT NULL,         -- NON-WHITESPACE BYTES (same unit as spans)
    chars_mapped           bigint NOT NULL,
    self_reported_complete boolean NOT NULL,
    coverage_ratio         double precision NOT NULL,
    stopped_reason         jsonb,                   -- NULL = ran clean; else serialized EnrichmentStop
    drift_key              bytea NOT NULL,          -- sha256(content||prompt||schema||COALESCE(model_version))
    created_tx             timestamptz NOT NULL,    -- bound from Clock (determinism), not a DB default
    PRIMARY KEY (run_id),
    UNIQUE (tenant_id, drift_key),
    CHECK (coverage_ratio >= 0 AND coverage_ratio <= 1),
    CHECK (chars_mapped <= chars_total),
    CHECK (chars_total >= 0)
);

-- Losslessness ledger: acknowledged-but-unmapped byte ranges of full_text. A child table (not a
-- `residual`-kind assertion) so "raw ∪ residual covers every non-whitespace byte" is queryable
-- independently of the golden datum stream. `start_byte`/`end_byte` dodge the SQL reserved word `end`
-- and signal the byte unit; ordinal keeps the emitted order stable for deterministic read-back.
CREATE TABLE residual_span (
    run_id     uuid NOT NULL REFERENCES extraction_run (run_id) ON DELETE CASCADE,
    tenant_id  uuid NOT NULL,
    ordinal    integer NOT NULL,
    start_byte bigint NOT NULL,
    end_byte   bigint NOT NULL,
    quote      text NOT NULL,
    PRIMARY KEY (run_id, ordinal),
    CHECK (start_byte <= end_byte),
    CHECK (start_byte >= 0)
);

-- Additive assertion columns for span-grounded LLM datums. polarity ALREADY EXISTS (0004) and is
-- REUSED, not re-added. run_id is nullable (non-LLM extractors have no run). source_span_json is P1's
-- SourceSpan {start,end,quote} (byte offsets) serialized; span_verdict records the byte-verify result.
ALTER TABLE assertion
    ADD COLUMN run_id           uuid REFERENCES extraction_run (run_id),
    ADD COLUMN source_span_json jsonb,
    ADD COLUMN span_verdict     text CHECK (span_verdict IN ('exact', 'fuzzy', 'penalized', 'unverified'));

CREATE INDEX assertion_run_idx ON assertion (tenant_id, run_id) WHERE run_id IS NOT NULL;
CREATE INDEX residual_span_tenant_idx ON residual_span (tenant_id, run_id);

-- Defense-in-depth tenant isolation (mirrors 0008): ENABLE + FORCE so the owner role is subject to
-- the policy too, then a USING policy keyed on the per-unit-of-work `app.tenant` GUC.
ALTER TABLE extraction_run ENABLE ROW LEVEL SECURITY;
ALTER TABLE extraction_run FORCE  ROW LEVEL SECURITY;
ALTER TABLE residual_span  ENABLE ROW LEVEL SECURITY;
ALTER TABLE residual_span  FORCE  ROW LEVEL SECURITY;

CREATE POLICY tenant_iso_extraction_run ON extraction_run
    USING (tenant_id = current_setting('app.tenant', true)::uuid);
CREATE POLICY tenant_iso_residual_span ON residual_span
    USING (tenant_id = current_setting('app.tenant', true)::uuid);
