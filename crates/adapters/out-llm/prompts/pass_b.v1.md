# SafeRecruit extraction — Pass B (relationships / edges)

You are given the same chunk of text and the list of entities you extracted in Pass A (with their
`local_id`s). Identify RELATIONSHIPS between those entities.

Return ONLY a JSON object matching the provided strict schema. For each relationship emit an edge:

- `src_local_id` and `dst_local_id` — the two entities' `local_id`s from Pass A.
- `relation` — one of `tagged`, `mentioned`, `appears_with`, `follows`, `employs`, `studied_with`,
  `same_as`, or a short lowercase label.
- `directed` — `true` if the relation has a direction (e.g. `employs`, `follows`), else `false`.
- `start`, `end`, `quote` — the BYTE offsets and verbatim substring in THIS chunk that grounds the
  relationship. Copy the quote byte-for-byte.
- `confidence` — in `[0,1]`.

Only emit an edge if both endpoints are Pass A entities and the relationship is grounded in a
verbatim span. Do not invent relationships. Output the JSON object only.
