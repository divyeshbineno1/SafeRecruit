-- P5 hybrid search. A REBUILDABLE CACHE over golden datums (never a source of truth): search_document
-- (weighted tsvector), search_facet (employer/university/skill drill-down + provenance), and
-- search_embedding (halfvec HNSW). All tenant-scoped + RLS'd. halfvec + HNSW-on-halfvec + the
-- iterative index scan require pgvector >= 0.7 / 0.8; migration 0001 created the extension unversioned,
-- so ALTER ... UPDATE pulls the newest version bundled in the pgvector/pgvector:pg16 image (>= 0.8),
-- guaranteeing halfvec is available on a fresh container. (access_log already admits 'search' — 0007.)
ALTER EXTENSION vector UPDATE;

-- The lexical document: a weighted tsvector over the byte-exact golden text projection.
CREATE TABLE search_document (
    tenant_id           uuid NOT NULL,
    canonical_person_id uuid NOT NULL,          -- a P1 PersonId already resolved to canonical (P2)
    display             text,                    -- golden display name (nullable — P1 name is Option)
    body_text           text NOT NULL,          -- byte-exact concat of golden text fields
    tsv                 tsvector NOT NULL,       -- to_tsvector('simple', body_text)
    golden_fingerprint  bytea NOT NULL,          -- sha256 over the BTreeMap-ordered golden tuples
    lang                text NOT NULL DEFAULT 'simple',
    is_stale            boolean NOT NULL DEFAULT false,
    built_at            timestamptz NOT NULL,     -- from the injected Clock
    PRIMARY KEY (tenant_id, canonical_person_id)
);
CREATE INDEX search_document_tsv_idx ON search_document USING gin (tsv);
CREATE INDEX search_document_stale_idx ON search_document (tenant_id, is_stale);

-- The facet rows. assertion_id in the PK means ONE person can have N rows for the same (kind,value)
-- (multiple corroborating assertions), so facet_filter is SELECT DISTINCT person + facet_counts is
-- COUNT(DISTINCT person). confidence is `double precision` (NEVER `real`): an f32 round-trip would
-- drop P1's 1e-6 grid and reorder/flake the golden. redaction_flag is mirrored from the golden datum
-- at reindex time, so Enforce masks over the cache without a live golden re-read.
CREATE TABLE search_facet (
    tenant_id           uuid NOT NULL,
    canonical_person_id uuid NOT NULL,
    facet_kind          text NOT NULL CHECK (facet_kind IN ('employer', 'university', 'skill')),
    value_normalized    text NOT NULL,          -- normalize_facet(): casefold+trim+ws-collapse
    value_display       text NOT NULL,          -- verbatim display, carried alongside the key
    confidence          double precision NOT NULL CHECK (confidence >= 0 AND confidence <= 1),
    assertion_id        uuid NOT NULL,          -- provenance ref back to the P2 assertion
    provenance          jsonb NOT NULL,          -- denormalized P1 Provenance (recording seam; cache is self-contained)
    redaction_flag      boolean NOT NULL DEFAULT false,
    PRIMARY KEY (tenant_id, canonical_person_id, facet_kind, value_normalized, assertion_id)
);
CREATE INDEX search_facet_access_idx ON search_facet (tenant_id, facet_kind, value_normalized);

-- The embedding: halfvec (HNSW supports > 2000 dims; plain vector caps at 2000). Dimension pinned in
-- the PK; a single (model, dimension) per index is enforced by a boot-guard query in the adapter.
CREATE TABLE search_embedding (
    tenant_id           uuid NOT NULL,
    canonical_person_id uuid NOT NULL,
    model               text NOT NULL,          -- 'text-embedding-3-large'
    dimension           integer NOT NULL,        -- 3072 (pinned)
    extractor_version   text NOT NULL,
    input_sha256        bytea NOT NULL,          -- sha256 of the exact embed input text
    embedding           halfvec(3072) NOT NULL,
    embedded_at         timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, canonical_person_id, model, dimension)
);
CREATE INDEX search_embedding_hnsw_idx ON search_embedding
    USING hnsw (embedding halfvec_cosine_ops) WITH (m = 16, ef_construction = 64);

-- Defense-in-depth tenant isolation (mirrors 0008/0009): ENABLE + FORCE + a USING policy keyed on the
-- per-unit-of-work `app.tenant` GUC.
ALTER TABLE search_document  ENABLE ROW LEVEL SECURITY;
ALTER TABLE search_document  FORCE  ROW LEVEL SECURITY;
ALTER TABLE search_facet     ENABLE ROW LEVEL SECURITY;
ALTER TABLE search_facet     FORCE  ROW LEVEL SECURITY;
ALTER TABLE search_embedding ENABLE ROW LEVEL SECURITY;
ALTER TABLE search_embedding FORCE  ROW LEVEL SECURITY;

CREATE POLICY tenant_iso_search_document ON search_document
    USING (tenant_id = current_setting('app.tenant', true)::uuid);
CREATE POLICY tenant_iso_search_facet ON search_facet
    USING (tenant_id = current_setting('app.tenant', true)::uuid);
CREATE POLICY tenant_iso_search_embedding ON search_embedding
    USING (tenant_id = current_setting('app.tenant', true)::uuid);
