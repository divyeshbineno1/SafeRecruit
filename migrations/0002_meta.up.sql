-- Singleton datastore-class marker read by the P2 in-datastore boot guard (dev refuses a
-- compliant/prod-tagged store). Migrations seed 'dev'; a compliant/prod deploy migration overrides.
CREATE TABLE saferecruit_meta (
    singleton       boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    datastore_class text NOT NULL CHECK (datastore_class IN ('dev', 'compliant', 'prod')),
    created_tx      timestamptz NOT NULL DEFAULT clock_timestamp()
);
INSERT INTO saferecruit_meta (datastore_class) VALUES ('dev');
