-- Append-only who-viewed/exported/withheld/searched audit. 'search' is included now (P5 needs it)
-- to avoid a later constraint migration. 'withhold' logs the predicate only, never the value.
CREATE TABLE access_log (
    access_id      uuid PRIMARY KEY,
    tenant_id      uuid NOT NULL,
    actor          text NOT NULL,             -- user/service principal
    action         text NOT NULL CHECK (action IN ('view', 'export', 'withhold', 'search')),
    subject_kind   text,
    subject_id     uuid,
    predicate      text,                       -- for 'withhold': WHAT was withheld (never the value)
    policy_profile text NOT NULL,              -- 'dev'|'compliant'|'prod'
    request_id     uuid,
    at             timestamptz NOT NULL        -- bound from Clock
);
