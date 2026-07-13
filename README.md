# SafeRecruit — OSINT Deep-Scan Engine (Python R&D)

An **eval-first, local-first, browser-automation-first** person-intelligence engine. From a name
(plus optional disambiguators or operator-supplied, consented session tokens) it composes tiered
acquisition behind a **corroboration gate** and emits a structured `PersonProfile`.

This is the research/eval engine — the place to prove a technique cheaply before it is hardened into
the production service. It is intentionally headless: every capability is drivable via `POST /deep-scan`.

## Layout

```
experiments/
  api.py            # deep-scan HTTP API — composes all tiers behind POST /deep-scan
  scan.py           # orchestrator + anonymous acquisition tiers
  obs.py            # ExperimentRun harness: provenance, corroboration gate, run-folder contract
  ig_*.py li_*.py x_browser.py   # per-platform authenticated readers (CDP-attach / consented sessions)
  niche_sweep.py phone_recon.py presence_sweep.py face_*.py   # enrichment / media tiers
  eval_*.py score.py    # eval tooling (recall + hard-FP against a gold set)
  EVAL_FRAMEWORK.md     # the tag classes + eval discipline
  API_QUICKSTART.md     # how to drive the API
```

## Principles (enforced in `obs.py`)

- **Corroboration gate** — an account/fact is `VERIFIED` only on **≥2 independent signals** or **one
  strong** (`identity_declared` / `cross_commit` / `id_match` / `face_match` / `email_verified`).
  Handle- or name-equality alone never verifies. Everything is kept and badged, never silently dropped.
- **Interaction-only edges** — graph edges are interactions (mention / reply / tag / co-contributor).
  Follows/connections are facts, never edges.
- **Absence ≠ clean** — a blocked/private/missing source yields `unavailable{reason}`; budget/depth
  stops log an explicit stop-reason. Never a silent empty or silent truncation.
- **Provenance on everything** — `source_url · captured_at · method` on every datum.
- **$0 / local-first** — local tools + free structured APIs + browser automation before any paid data API.

## Structured-source layer

Beyond scraped SERPs, the engine queries mechanistically-independent structured APIs
(Bluesky · Hacker News · Wikidata · OpenAlex co-author graph · Wayback) so a hit there *corroborates*
a scraped one rather than repeating it.

## Safety & consent

**Consented-subject research only.** Session tokens are the operator's own accounts, kept strictly
local (never committed), and rotated after use. No real subject data, credentials, run outputs, or
eval sheets are included in this repository — configure your own via environment variables.
