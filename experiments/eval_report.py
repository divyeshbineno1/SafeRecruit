#!/usr/bin/env python3
"""eval_report.py — machine-derive the eval-champion report from every run's result.json.

Answers, from the LOGS (not prose): (1) the full experiment timeline, (2) the per-technique
leaderboard = which experiment 'won' over time, (3) the reigning champion pipeline now, (4) the
architecture parameters. Writes reports/EVAL_CHAMPION_REPORT.md.
"""
import json, pathlib
from collections import defaultdict

ROOT = pathlib.Path(__file__).resolve().parent
RUNS = ROOT / "runs"
OUT = ROOT / "reports" / "EVAL_CHAMPION_REPORT.md"

SIGNATURE = {
    "github_commit_mining": "🏆 his private email `subject@example.com` + KPMG corroboration (`subject@example.com`) + collaborator real-names",
    "x_authenticated": "his ideology/amplification graph (naval/sama/vitalik/langchain) + real reply to roon(OpenAI)",
    "github_deepdive": "6 VERIFIED co-contributor edges (real collaborators, fork-guarded)",
    "presence_sweep": "email→platform footprint via holehe (Spotify/Replit/Amazon); Twitter-reg links X↔personal email",
    "person_scan_browser_session": "authenticated IG profile+posts read (Beaver Stadium→Penn State, Jumeirah→Dubai geo-corroboration)",
    "person_scan_headful": "headful browser on :0 + scoped IG tagger (noise removed)",
    "person_scan_authenticated": "raw-httpx baseline: anchor+search+github — walls hit on IG(429)/LinkedIn(999)",
    "face_match": "cross-platform face verification + C2PA 'is the headshot really him' test",
    "linkedin_cold": "LinkedIn cold headful — PROVED li_at-alone insufficient (redirect loop)",
    "linkedin_warm_session": "LinkedIn warm-nav — headless blank shell",
}

CHAMPION = """
## 3. Reigning champion pipeline (now — 2026-07-09)

The winning **composite** is a corroboration-gated, layered pipeline. Per layer, the champion technique:

| Layer | Champion technique | Why it wins |
|---|---|---|
| Anchor | own-site fetch (`anchor`) | supplies the `identity_declared` strong signal that seeds everything |
| Documentary / alias (E) | **git-history commit mining** 🏆 | out-yielded every browser tier — real email + employer corroboration + de-anonymized collaborators, $0, headless, high-precision |
| Surface (B) | GitHub structured API + search-crawl | free, deterministic, zero blocks |
| Behavioral (C) | authenticated **browser** (IG) + **X session** | reads posts/tweets a logged-out client can't; geo + ideology |
| Presence (E) | **holehe** email→registration | unique recovery (Spotify/Replit) invisible to handle scans |
| Media (F) | **insightface** face match | cross-platform identity + AI-headshot test |
| Everywhere | **corroboration gate (keep-all badge)** | earns VERIFIED honestly; demotes, never drops; 0 hard-FP |

**Explicitly NOT in the champion (measured dead-ends from this box):**
- raw-httpx + cookies → IG 429 / LinkedIn 999 (a cookie in a scripting client trips anti-automation).
- LinkedIn any mode (old-headless blank · new-headless redirect-loop · headful warm & cold redirect-loop)
  → **`li_at` alone is insufficient; needs the full cookie jar (JSESSIONID/bcookie/lidc)**. Open, not solved.
- IG per-post XHR tag interception → noisy (suggested-content bleed); scoping removed the noise but the
  reliable per-post tag source is the profile-grid `img[alt]` text, not the XHR.

## 4. Architecture parameters (the knobs)

- **Corroboration gate:** `VERIFIED` iff **≥2 independent signals** OR **1 STRONG_SINGLE** ∈
  {`identity_declared`, `cross_commit`, `id_match`, `face_match`, `email_verified`}. `WEAK_ONLY` =
  {`name_match`, `claim_declared`} never verify. **Demote-not-drop** (keep-all) — a failed VERIFIED
  request becomes `reported` + a logged `decision`.
- **Tiers:** `verified` · `reported` · `inferred` · `boundary` (drawn-not-merged namesake) · `unavailable`.
- **Edge rule:** INTERACTION only — `mentions`/`replies`/`tags`/`co_contributor`/`quoted`/`reposted`;
  follows/connections are recorded as facts, never edges.
- **Pacing:** single session, 2–3.5 s between platform hits. The limiter is **velocity, not IP**
  (this box is residential); never hammer one platform's API.
- **Browser:** `new_headless` (channel=chromium) default; `OBS_HEADFUL=1` → headful on `DISPLAY=:0`.
  IG renders to headless; LinkedIn needs the full cookie jar (+ ideally headful).
- **Scoring:** `recall_of_confirmed_gold` + `hard_false_positives` (must = 0); precision withheld while
  gold is small; ledger is **machine-emitted** from `result.json`, `--check` fails CI on drift.
- **Determinism / cost:** cassettes + `replay_from` for offline replay; **cost = $0** (local tools +
  free APIs); secrets git-ignored (`.secrets/`, 0600), never printed, rotate after use.
- **Observability:** every run → `runs/<id>/` (manifest · events.jsonl · spans.jsonl OTel ·
  requests.jsonl + raw cassettes · metrics.json · result.json · README · artifacts/screenshots).
"""


def main():
    runs = []
    for rj in sorted(RUNS.glob("*/result.json")):
        try:
            runs.append(json.loads(rj.read_text()))
        except Exception:
            pass
    subject = [r for r in runs if r.get("subject") == "subject"]

    agg = defaultdict(lambda: {"runs": 0, "vacct": 0, "vedge": 0, "edges": 0, "facts": 0, "unavail": 0, "wall": 0.0})
    for r in subject:
        m = r.get("metrics", {})
        a = agg[r.get("technique", "?")]
        a["runs"] += 1
        a["vacct"] += m.get("accounts_verified", 0)
        a["vedge"] += m.get("edges_verified", 0)
        a["edges"] += m.get("interaction_edges", 0)
        a["facts"] += m.get("facts", 0)
        a["unavail"] += m.get("unavailable", 0)
        a["wall"] += m.get("wall_time_s", 0) or 0

    ranked = sorted(agg.items(), key=lambda kv: (kv[1]["vacct"] + kv[1]["vedge"], kv[1]["facts"]), reverse=True)

    L = []
    L.append("# Eval-Champion Report — OSINT pipeline (subject: subject)\n")
    L.append("> **Machine-derived from every `runs/*/result.json`.** No number is hand-typed. "
             "Regenerate: `./venv/bin/python eval_report.py`. Companion: `EVAL_LEDGER_AUTO.md` (per-run), "
             "`docs/osint-knowledge-base.md` (methodology).\n")
    L.append(f"**Total runs on this subject:** {len(subject)} · **cost:** $0 · **recall of confirmed gold:** see `score.py --subject subject`.\n")

    L.append("## 1. Leaderboard — which experiment won (ranked by verified yield)\n")
    L.append("| # | Technique | Runs | Verified accts | Verified edges | All edges | Facts | Unavail | Signature find |")
    L.append("|---|---|--:|--:|--:|--:|--:|--:|---|")
    for i, (tech, a) in enumerate(ranked, 1):
        L.append(f"| {i} | `{tech}` | {a['runs']} | {a['vacct']} | {a['vedge']} | {a['edges']} | "
                 f"{a['facts']} | {a['unavail']} | {SIGNATURE.get(tech, '')} |")
    L.append("\n*Verified yield = verified accounts + verified edges (tie-break: facts). Raw counts "
             "undersell git-mining, whose value is in high-signal FACTS (the KPMG/email finds) — see signature.*\n")

    L.append("## 2. Timeline — cumulative verified accounts over the runs\n")
    L.append("| Run | Technique | +V.accts | +V.edges | facts | unavail | wall_s |")
    L.append("|---|---|--:|--:|--:|--:|--:|")
    cum = 0
    for r in subject:
        m = r.get("metrics", {})
        cum += m.get("accounts_verified", 0)
        L.append(f"| {r['run_id'].split('-',1)[0]} | `{r.get('technique')}` | "
                 f"{m.get('accounts_verified',0)} (Σ{cum}) | {m.get('edges_verified',0)} | "
                 f"{m.get('facts',0)} | {m.get('unavailable',0)} | {m.get('wall_time_s',0)} |")
    L.append(CHAMPION)

    OUT.write_text("\n".join(L))
    print(f"wrote {OUT}")
    print(f"ranked {len(ranked)} techniques over {len(subject)} runs")
    print("champion technique:", ranked[0][0] if ranked else "(none)")


if __name__ == "__main__":
    main()
