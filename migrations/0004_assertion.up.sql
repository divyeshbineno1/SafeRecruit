-- The append-only bitemporal assertion ledger. Field-agnostic (new attributes need no schema
-- change). valid_from/valid_to = true-in-world; tx_from/tx_to = believed-when. The only mutation is
-- supersession (close tx_to + insert). polarity keeps negated/uncertain as evidence; only 'asserted'
-- rows may become golden. object_kind='unavailable' makes "absence != clean" representable.
CREATE TABLE assertion (
    assertion_id      uuid NOT NULL,
    tenant_id         uuid NOT NULL,
    subject_kind      text NOT NULL CHECK (subject_kind IN ('person', 'identity', 'edge')),
    subject_id        uuid NOT NULL,          -- raw id; edges use deterministic uuid_v5
    predicate         text NOT NULL,          -- 'skill','employer','handle','tagged',...
    object_kind       text NOT NULL CHECK (object_kind IN ('literal', 'person', 'identity', 'edge_target', 'unavailable')),
    value_json        jsonb NOT NULL,         -- value (+ normalized) OR {state,reason} for unavailable
    polarity          text NOT NULL DEFAULT 'asserted' CHECK (polarity IN ('asserted', 'negated', 'uncertain')),
    edge_src          uuid,                   -- non-null iff subject_kind='edge' (raw endpoint)
    edge_dst          uuid,                   -- non-null iff subject_kind='edge' (raw endpoint)
    relation          text,                   -- edge relation enum when subject_kind='edge'
    directed          boolean,                -- edge direction when subject_kind='edge'
    source_id         uuid NOT NULL REFERENCES source (source_id),
    extractor         text NOT NULL,          -- 'llm.passA','deterministic.merge',...
    extractor_version text NOT NULL,
    method            text NOT NULL,          -- provenance.method
    confidence        double precision NOT NULL CHECK (confidence >= 0 AND confidence <= 1),
    prov_confidence   double precision NOT NULL CHECK (prov_confidence >= 0 AND prov_confidence <= 1),  -- provenance.confidence (extractor's own confidence; may differ from the datum confidence)
    is_current        boolean NOT NULL DEFAULT false,     -- survivorship cache (Rust winner)
    supersedes        uuid,                   -- lineage: prior assertion_id this row replaced
    valid_from        timestamptz NOT NULL,
    valid_to          timestamptz NOT NULL DEFAULT 'infinity',
    tx_from           timestamptz NOT NULL,   -- bound from Clock
    tx_to             timestamptz NOT NULL DEFAULT 'infinity',
    PRIMARY KEY (assertion_id),
    CHECK ((subject_kind = 'edge') = (edge_src IS NOT NULL AND edge_dst IS NOT NULL AND relation IS NOT NULL AND directed IS NOT NULL)),
    CHECK (valid_from < valid_to),
    CHECK (tx_from < tx_to),
    CHECK (NOT is_current OR (tx_to = 'infinity' AND polarity = 'asserted'))
);
