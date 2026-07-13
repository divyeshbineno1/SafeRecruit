#!/usr/bin/env python3
"""eval_xlsx.py — turn a deep-scan run into an Excel worksheet you tick off.

    ./venv/bin/python eval_xlsx.py <run_id | subject_key>

Every account / fact / edge / associate becomes ONE row with FULL PROVENANCE (Source URL · Method/tier ·
Captured-UTC), a **Verdict** dropdown you fill (✓ correct / ✗ wrong / ~ namesake / ? unclear / — skip),
and a **Gold** hint auto-flagging rows that match the gold set. The Summary sheet shows run metadata, a
**provenance-completeness** analysis (how traceable the findings are), a LIVE verdict tally, and the gold
recall/hard-FP. Output: reports/<subject>-eval-<run_id>.xlsx
"""
import json, sys, pathlib
from openpyxl import Workbook
from openpyxl.styles import Font, PatternFill, Alignment
from openpyxl.worksheet.datavalidation import DataValidation

ROOT = pathlib.Path(__file__).resolve().parent
RUNS, REPORTS, GOLD = ROOT / "runs", ROOT / "reports", ROOT / "_gold"
VERDICTS = '"✓ correct,✗ wrong,~ namesake,? unclear,— skip"'
TIER_FILL = {"verified": "C6EFCE", "reported": "FFF2CC", "inferred": "E7E6E6", "boundary": "FFC7CE",
             "unavailable": "D9D9D9", "—": "FFFFFF"}
HDR_FILL = PatternFill("solid", fgColor="1F4E78"); HDR_FONT = Font(bold=True, color="FFFFFF")
NOISE = ("cookie_names", "voyager", "ig_following_count", "ig_followers_count", "ig_captions", "x_tweet",
         "web_result:", "pivot_result:", "web_content:", "firm_page:")   # raw crawl material — it backs the Source URL col

# field-prefix → the tier/method that produced it (fallback provenance for runs predating the obs `method` stamp)
METHOD_BY_PREFIX = [
    ("llm_", "llm_parse"), ("inferred_", "infer"), ("corroborated_", "pivot"), ("pivot_result", "pivot"),
    ("web_result", "web_research"), ("web_content", "web_research"), ("firm_page", "web_research"),
    ("firm_colleague", "web_research"), ("commit_email", "gitmine"), ("collaborator_email", "gitmine"),
    ("github_", "github"), ("holehe", "holehe"), ("gravatar", "gravatar"), ("li_", "linkedin_auth"),
    ("x_", "x_auth"), ("ig_", "instagram_auth"), ("firm", "web_research"),
]


def derive_method(cat, item):
    if item.get("method"):
        return item["method"]                        # real provenance (new runs)
    if cat == "account":
        return {"dev": "github/gitmine", "social": "auth/enum", "web": "web_research",
                "identity": "gravatar/declared", "niche": "niche"}.get(item.get("source_category"), item.get("source_category") or "?")
    if cat == "fact":
        for pfx, meth in METHOD_BY_PREFIX:
            if item["field"].startswith(pfx):
                return meth
    if cat == "edge":
        return "gitmine" if item.get("edge_type") == "co_contributor" else "auth-mention"
    return "?"


def resolve_run(arg):
    if (RUNS / arg / "result.json").exists():
        return RUNS / arg
    for pat in (f"*-deep_scan-{arg}", f"*{arg}*"):
        cands = [c for c in sorted(RUNS.glob(pat)) if (c / "result.json").exists()]
        if cands:
            return cands[-1]
    raise SystemExit(f"no run found for {arg!r}")


def load_gold(subject):
    p = GOLD / f"{subject}.json"
    if not p.exists():
        return None
    g = json.loads(p.read_text())
    good, names = set(), set()
    for a in g.get("accounts", []):
        for v in (a.get("handle"), a.get("url"), a.get("id")):
            if v: good.add(str(v).lower().rstrip("/"))
    for n in g.get("namesakes_not_subject", []):
        for v in (n.get("handle"), n.get("note")):
            if v: names.add(str(v).lower())
    return {"good": good, "namesakes": names, "raw": g}


def gold_hint(gold, value, url):
    if not gold:
        return ""
    blob = f"{value or ''} {url or ''}".lower()
    if any(gv and gv in blob for gv in gold["good"]):
        return "known-good"
    if any(nm and len(nm) > 3 and nm in blob for nm in gold["namesakes"]):
        return "known-namesake"
    return ""


def main():
    if len(sys.argv) < 2:
        raise SystemExit("usage: eval_xlsx.py <run_id | subject_key>")
    rd = resolve_run(sys.argv[1])
    res = json.loads((rd / "result.json").read_text())
    summ = json.loads((rd / "summary.json").read_text()) if (rd / "summary.json").exists() else {}
    subj, rid, m = res.get("subject", "subject"), res.get("run_id", rd.name), res.get("metrics", {})
    gold = load_gold(subj)

    rows, seen = [], set()   # each row: (cat, type, value, source_url, method, captured, tier, signals)
    for a in res.get("accounts", []):
        k = f"{a['platform']}:{(a.get('handle') or a.get('url') or '').lower().rstrip('/')}"
        if k in seen:
            continue
        seen.add(k)
        rows.append(("account", a["platform"], a.get("handle") or a.get("url"), a.get("url") or "",
                     derive_method("account", a), a.get("captured_at") or "", a["tier"], ",".join(a.get("corroboration", []))))
    for f in res.get("facts", []):
        if f["field"].startswith(NOISE):
            continue
        rows.append(("fact", f["field"], str(f.get("value"))[:500], f.get("source_url") or "",
                     derive_method("fact", f), f.get("captured_at") or "", f.get("tier"), ",".join(f.get("signals", []))))
    for e in res.get("interaction_edges", []):
        rows.append(("edge", e["edge_type"], e.get("other"), (e.get("evidence") or "")[:180],
                     derive_method("edge", e), e.get("captured_at") or "", e.get("tier"), ",".join(e.get("signals", []))))
    for asc in (summ.get("associates") or []):
        rows.append(("associate", asc.get("via"), asc.get("name"), asc.get("run_id", ""),
                     "recursion", "", "reported" if asc.get("report_exists") else "—",
                     f"{asc.get('verified_accounts', 0)} verified"))

    wb = Workbook(); ws = wb.active; ws.title = "Findings"
    hdr = ["#", "Category", "Type / Platform", "Value", "Source URL", "Method (tier)", "Captured (UTC)",
           "Tier", "Signals", "Gold", "Verdict", "Notes"]
    ws.append(hdr)
    for c in range(1, len(hdr) + 1):
        cell = ws.cell(1, c); cell.fill = HDR_FILL; cell.font = HDR_FONT
    VCOL = 11  # Verdict column (K)
    for i, r in enumerate(rows, start=1):
        cat, typ, val, src, meth, cap, tier, sigs = r
        gh = gold_hint(gold, val, src)
        ws.append([i, cat, typ, val, src, meth, (cap or "")[:19], tier, sigs, gh, "", ""])
        ws.cell(ws.max_row, 8).fill = PatternFill("solid", fgColor=TIER_FILL.get(str(tier), "FFFFFF"))
        if gh:
            ws.cell(ws.max_row, 10).fill = PatternFill("solid", fgColor="C6EFCE" if gh == "known-good" else "FFC7CE")
    dv = DataValidation(type="list", formula1=VERDICTS, allow_blank=True)
    ws.add_data_validation(dv); dv.add(f"K2:K{len(rows) + 1}")
    ws.freeze_panes = "A2"
    for col, w in zip("ABCDEFGHIJKL", (5, 11, 20, 44, 40, 15, 20, 10, 18, 15, 13, 26)):
        ws.column_dimensions[col].width = w

    # ---- Summary sheet ----
    s = wb.create_sheet("Summary")
    s["A1"] = f"{subj} — deep-scan eval"; s["A1"].font = Font(bold=True, size=14)
    meta = [("run_id", rid), ("wall_s", m.get("wall_time_s")), ("cost_usd", m.get("cost_usd")),
            ("accounts_total", m.get("accounts_total")), ("accounts_verified", m.get("accounts_verified")),
            ("interaction_edges", m.get("interaction_edges")), ("facts", m.get("facts")),
            ("unavailable", m.get("unavailable")), ("findings_rows", len(rows))]
    r0 = 3
    for i, (k, v) in enumerate(meta):
        s.cell(r0 + i, 1, k).font = Font(bold=True); s.cell(r0 + i, 2, v)

    # PROVENANCE ANALYSIS
    facts = res.get("facts", [])
    p0 = r0 + len(meta) + 1
    s.cell(p0, 1, "PROVENANCE ANALYSIS").font = Font(bold=True, color="1F4E78")
    prov = [("facts with source_url", f"{sum(1 for f in facts if f.get('source_url'))}/{len(facts)}"),
            ("facts with method", f"{sum(1 for f in facts if f.get('method'))}/{len(facts)}"),
            ("facts with captured_at", f"{sum(1 for f in facts if f.get('captured_at'))}/{len(facts)}"),
            ("findings with a Source URL", f'=COUNTIF(Findings!E2:E{len(rows)+1},"http*")'),
            ("findings with a Method", f'=COUNTA(Findings!F2:F{len(rows)+1})')]
    for i, (k, v) in enumerate(prov):
        s.cell(p0 + 1 + i, 1, k); s.cell(p0 + 1 + i, 2, v)

    # LIVE VERDICT TALLY
    t0 = p0 + len(prov) + 2
    s.cell(t0, 1, "VERDICT TALLY (live)").font = Font(bold=True, color="1F4E78")
    for i, label in enumerate(["✓ correct", "✗ wrong", "~ namesake", "? unclear", "— skip"]):
        s.cell(t0 + 1 + i, 1, label); s.cell(t0 + 1 + i, 2, f'=COUNTIF(Findings!K2:K{len(rows)+1},"{label}")')
    s.cell(t0 + 6, 1, "(unmarked)"); s.cell(t0 + 6, 2, f'={len(rows)}-COUNTA(Findings!K2:K{len(rows)+1})')

    if gold:
        g0 = t0 + 8
        s.cell(g0, 1, f"GOLD (_gold/{subj}.json)").font = Font(bold=True, color="1F4E78")
        s.cell(g0 + 1, 1, "gold accounts"); s.cell(g0 + 1, 2, len(gold["raw"].get("accounts", [])))
        s.cell(g0 + 2, 1, "gold namesakes"); s.cell(g0 + 2, 2, len(gold["raw"].get("namesakes_not_subject", [])))
        s.cell(g0 + 3, 1, "rows flagged known-good"); s.cell(g0 + 3, 2, f'=COUNTIF(Findings!J2:J{len(rows)+1},"known-good")')
        s.cell(g0 + 4, 1, "rows flagged known-namesake"); s.cell(g0 + 4, 2, f'=COUNTIF(Findings!J2:J{len(rows)+1},"known-namesake")')
    s.column_dimensions["A"].width = 30; s.column_dimensions["B"].width = 42

    REPORTS.mkdir(exist_ok=True)
    out = REPORTS / f"{subj}-eval-{rid}.xlsx"
    wb.save(out)
    print(f"wrote {out}  ({len(rows)} rows{' · gold-matched' if gold else ''})")


if __name__ == "__main__":
    main()
