-- Canonical person resolution over the `same_as` connected component (both directions, cycle-
-- guarded), returning the lowest UUIDv7 = deterministic canonical. Plus the golden_datum read view.
CREATE FUNCTION canonical_person(p_tenant uuid, p_id uuid) RETURNS uuid
LANGUAGE sql STABLE AS $$
    WITH RECURSIVE comp(id, path) AS (
        SELECT p_id, ARRAY[p_id]
        UNION ALL
        SELECT
            CASE WHEN a.edge_src = c.id THEN a.edge_dst ELSE a.edge_src END,
            c.path || CASE WHEN a.edge_src = c.id THEN a.edge_dst ELSE a.edge_src END
        FROM comp c
        JOIN assertion a
            ON a.tenant_id = p_tenant
           AND a.relation = 'same_as'
           AND a.tx_to = 'infinity'
           AND a.is_current
           AND (a.edge_src = c.id OR a.edge_dst = c.id)
        WHERE NOT (CASE WHEN a.edge_src = c.id THEN a.edge_dst ELSE a.edge_src END) = ANY (c.path)
    )
    -- Postgres has no built-in min(uuid) aggregate; ORDER BY on the uuid type yields the same
    -- lowest-UUIDv7 (byte-ordered == time-ordered for v7) as P1's `min` over PersonId.
    SELECT id FROM comp ORDER BY id LIMIT 1;
$$;

-- security_invoker=true evaluates the base-table RLS as the QUERYING role (not the view owner), so
-- the view cannot leak across tenants when RLS is forced on `assertion`.
CREATE VIEW golden_datum WITH (security_invoker = true) AS
    SELECT a.*, canonical_person(a.tenant_id, a.subject_id) AS canonical_id
    FROM assertion a
    WHERE a.is_current AND a.tx_to = 'infinity';
