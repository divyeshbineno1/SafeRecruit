DROP POLICY IF EXISTS tenant_iso_search_embedding ON search_embedding;
DROP POLICY IF EXISTS tenant_iso_search_facet ON search_facet;
DROP POLICY IF EXISTS tenant_iso_search_document ON search_document;
DROP TABLE IF EXISTS search_embedding;
DROP TABLE IF EXISTS search_facet;
DROP TABLE IF EXISTS search_document;
-- `ALTER EXTENSION vector UPDATE` is not reversibly downgradable; the extension version is left as-is.
