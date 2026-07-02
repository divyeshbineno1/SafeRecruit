-- Provenance source table. `authority` feeds the survivorship rank; `captured_at` is provenance.
CREATE TABLE source (
    source_id   uuid PRIMARY KEY,
    tenant_id   uuid NOT NULL,
    source_kind text NOT NULL,               -- 'public_web','linkedin','manual',...
    origin_url  text,                         -- provenance.source_url
    method      text NOT NULL,               -- 'fetch','api','oauth','manual'
    authority   smallint NOT NULL,           -- survivorship rank input (higher = more authoritative)
    captured_at timestamptz NOT NULL,         -- provenance.captured_at
    raw_sha256  bytea,                        -- content-addressed link to RawStore (P3)
    robots_ok   boolean,                      -- politeness record (P3)
    tx_from     timestamptz NOT NULL          -- bound from Clock
);
