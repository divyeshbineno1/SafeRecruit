# OSINT Pipeline — Standardized Evaluation & Observability Framework

> Every experiment must answer empirically: **"vs baseline, we recovered X more verified results at Y%
> precision, $Z cost, N seconds."** No vibes. This doc defines the tag classes, the record schema, the
> metrics, the gold set, the A/B statement, and the logging convention. The living scoreboard is
> `EVAL_LEDGER.md`.

---

## 1. Tag classes (the controlled vocabulary — every logged item carries these)

```python
class Layer(Enum):              # the information taxonomy A–G
    A_ANCHOR; B_SURFACE; C_BEHAVIORAL; D_DOCUMENTARY; E_ALIAS_CORRELATION; F_MEDIA_CORPUS; G_INFERENCE

class Technique(Enum):
    USERNAME_ENUM; SEARCH_CRAWL; STRUCTURED_API; EMAIL_OSINT; BROWSER_ANON; BROWSER_SESSION;
    REVERSE_IMAGE; ASSOCIATE_GRAPH; ALIAS_CORRELATION; MEDIA_TRANSCRIBE; SENTIMENT; IDEOLOGY; RESEARCH

class AuthMode(Enum):    ANONYMOUS; SESSION; API_KEY
class SourceCategory(Enum): SOCIAL; DEV; GAMING; MUSIC; CONTENT; FORUM; REGISTRY; NEWS; ACADEMIC; MEDIA; SEARCH
class ConfidenceTier(Enum): VERIFIED (>=0.85, corroborated); REPORTED (0.5–0.85); INFERRED (<0.5)
class CorroborationSignal(Enum):
    NAME_MATCH; AVATAR_PHASH; DECLARED_LINK; FACE_MATCH; EMAIL_MATCH; CROSS_COMMIT;
    RECIPROCAL_FOLLOW; BIO_MATCH; GEO_MATCH; ID_MATCH
class Verdict(Enum):     KEEP; BOUNDARY; DROP        # admission decision (keep-all: BOUNDARY is drawn-not-expanded)
```

**Discipline (non-negotiable):** a hit is `VERIFIED` only with **≥2 independent `CorroborationSignal`s** OR a
single strong one (declared-link on the subject's own property, cross-commit, name-in-page-title). Handle
equality alone → `INFERRED`/`BOUNDARY`, never `VERIFIED`. This is the false-positive gate that made the
first bakeoff trustworthy (it correctly killed the pbase/"lalo" match).

## 2. Record schema (the "classes")

```python
AccountHit { platform, handle, url, source_category, auth_mode, confidence:float,
             tier:ConfidenceTier, corroboration:[CorroborationSignal], first_seen_run }
Fact       { field, value, source_url, tier, confidence, technique, captured_at }
PivotKey   { kind:(handle|email|domain|phone|face|id|username), value, from_technique }
Provenance { source_url, captured_at, method, tool_at_version }          # on EVERY datum
ExperimentResult { run_id, technique, layer, subject, auth_mode,
                   accounts:[AccountHit], facts:[Fact], pivots:[PivotKey],
                   metrics:Metrics, reliability, cost_usd, wall_time_s, verdict, gaps, raw_log_path }
```

## 3. Metrics (defined so A/B is apples-to-apples)

| Metric | Definition |
|---|---|
| `accounts_total` / `accounts_verified` | all hits / hits with tier=VERIFIED |
| `fp_rate` | flagged-false-positive / accounts_total |
| `new_verified_vs_baseline` | VERIFIED accounts **not already in the gold set** (the "+X results" number) |
| `coverage` (recall) | verified_recovered / gold_set_size |
| `precision` | correct / claimed, judged against gold + cross-technique agreement |
| `unique_recovery` | accounts/facts ONLY this technique produced (nobody else did) |
| `facts_n`, `pivots_n` | counts |
| `cost_usd` | must be **0** in the browser-first/local phase |
| `wall_time_s`, `reliability` | latency; blocks/429s/CAPTCHAs encountered |
| `yield_per_second` | accounts_verified / wall_time_s (efficiency) |

## 4. The gold set (how "accuracy %" is computed)

`experiments/_gold/<subject>.json`. An account/fact enters GOLD when **corroborated by ≥2 independent
techniques** OR a strong single signal (declared-link / cross-commit / name-in-title). It grows as
techniques agree. Precision/coverage are scored against it.
**Honesty flag:** bootstrapped gold is mildly circular — always tag a "new" account as unverified until a
second technique or a human confirms it; report coverage against the *human-confirmed* subset separately.

## 5. The required A/B statement (every experiment emits this)

> **Technique T (Layer L, auth A) vs baseline:** +N verified accounts (+P%), +F facts, precision X%
> (Δ vs baseline), FP-rate Y%, unique recoveries: [...], cost $0, time Ns, reliability: [...].
> **Verdict:** worth-it / not, because …

## 6. Observability & logging convention

- **Structured JSONL per run** → `experiments/_results/<run_id>__<technique>.jsonl` — one record per
  account/fact/event, each carrying its full tag set (§1) + provenance.
- **One ledger row per run** appended to `EVAL_LEDGER.md` (the living A/B table).
- **LLM steps** (sentiment/ideology/extraction) log `{model, prompt_id, tokens_in/out, latency, cost}` per
  call; wire to **Langfuse** once the self-hosted instance is up (sessions=one scan, spans=stages).
- **Provenance on every datum**: `{source_url, captured_at, method, tool@version}`.
- **Run IDs**: `<YYYYMMDD-HHMM>-<technique>-<subject>` (timestamp injected — agents can't read the clock).

## 7. Determinism / replay

Raw responses → `experiments/_raw/<sha256>` → cassettes → offline replay for regression. Fixed subject +
fixed seed → reproducible metrics. A blocked source is logged as `unavailable{reason}` — **never a silent
empty** (absence ≠ clean).

## 8. Environment caveat (a first-class eval axis)

This box's **datacenter IP is rate-limited/blocked** by search engines and Instagram (429). Therefore
`auth_mode` results are **not comparable across IPs** — tag every run with `egress: datacenter|residential`.
The big-platform + session tiers must be re-run from a **residential IP** (the user's machine) to measure
their true ceiling. Long-tail sites (maigret) and structured APIs (GitHub) are unaffected.
*(Update: this box IS residential — ACT Fibernet Hyderabad — so the blocks were VELOCITY, not IP. Pace
single-session requests + use a real browser; do not hammer any one platform's API.)*

## 9. What counts as a CONNECTION — the edge rule (corrected 2026-07-07)

**A follow / follower / connection is NOT a tie — it is noise.** Run 2 proved it: the 499 IG follows +
500+ LinkedIn connections are dominated by follow-for-follow and mass-follow accounts. A **true tie is an
INTERACTION**:
- the subject **mentions** someone in a post (`mentions`),
- someone **mentions** the subject (`mentioned_by`),
- the subject **responds** (reply / comment / like / repost / quote) to a post that mentions or tags them
  (`responded_to` / `reply` / `reposted` / `quoted`), or a `tagged` relationship,
- **verified collaboration** (`co_author` / `co_contributor`).

Passive follows are recorded as **facts**, never edges. `obs.edge()` **enforces this in code** — it rejects
follow/connection edge types and demotes them to a fact. The associate graph is built from interaction
edges only.

## 10. Observability harness — `obs.py` (every experiment runs through it)

Import `from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED, BOUNDARY`; wrap the experiment in
`with ExperimentRun(technique, layer, subject, auth_mode=...) as run:`. It writes one **organized folder per
run** — `runs/<run_id>/`:

| File | Contents |
|---|---|
| `manifest.json` | run_id, config, **git_sha**, **egress_ip**, host, start/end, wall_time |
| `events.jsonl` | one tagged structured record per event (account/edge/fact/decision/unavailable/span) |
| `spans.jsonl` | **OpenTelemetry-style** trace_id/span_id/parent/duration — OTLP- & Langfuse-ingestable |
| `requests.jsonl` + `raw/<sha>.bin` | **every HTTP auto-logged + cassetted** (replayable; block/429 auto-flagged → `unavailable`) |
| `metrics.json` | computed metrics (verified accounts, interaction edges, blocks, wall_time, cost=$0) |
| `result.json` | the full `ExperimentResult` + a ready-to-paste ledger row |
| `README.md` · `artifacts/` | human summary · screenshots / PDFs / downloads |

All HTTP goes through `run.http(...)` (auto-logged + cassetted). Langfuse (self-hosted) can ingest
`spans.jsonl` for a trace UI — wire it when the instance is up; the harness is already OTLP-shaped.
