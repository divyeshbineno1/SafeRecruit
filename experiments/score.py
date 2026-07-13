#!/usr/bin/env python3
"""score.py — compute eval metrics from runs/ against _gold/, and MACHINE-EMIT the ledger.

The audit's core finding was that every accuracy number was prose, hand-typed, and drifted upward
from what the harness actually recorded. This script is the fix: numbers come only from
runs/<id>/result.json scored against _gold/<subject>.json. Nothing is typed by hand.

Usage:
    python score.py --subject operator            # scorecard for one subject
    python score.py --emit-ledger                # (re)write EVAL_LEDGER_AUTO.md from all runs
    python score.py --check                      # CI: exit 1 if the on-disk auto-ledger has drifted

Honesty rules baked in:
  • Precision against a tiny gold set is misleading, so we DO NOT print a flattering precision.
    We print recall-of-gold, hard-FP (verified hits matching a known namesake = definitely wrong),
    and unlabeled-verified (unknown truth → needs human labeling). Small gold is flagged loudly.
  • Brier/ECE only over accounts that have a numeric confidence AND a gold truth label; else "n/a".
"""
import json, sys, argparse, pathlib

ROOT = pathlib.Path(__file__).resolve().parent
RUNS = ROOT / "runs"
GOLD = ROOT / "_gold"
AUTO_LEDGER = ROOT / "EVAL_LEDGER_AUTO.md"


def norm(s):
    return (s or "").strip().lower().rstrip("/")


def acct_key(platform, handle=None, url=None, id=None, value=None):
    ident = handle or id or value or (url or "").rsplit("/", 1)[-1]
    return f"{norm(platform)}:{norm(ident)}"


def load_gold(subject):
    p = GOLD / f"{subject}.json"
    if not p.exists():
        return None
    g = json.loads(p.read_text())
    confirmed, bootstrapped, namesakes = set(), set(), set()
    for a in g.get("accounts", []):
        k = acct_key(a["platform"], a.get("handle"), a.get("url"), a.get("id"))
        (confirmed if a.get("status") == "human_confirmed" else bootstrapped).add(k)
    for e in g.get("emails", []):
        k = acct_key("email", value=e["value"])
        (confirmed if e.get("status") == "human_confirmed" else bootstrapped).add(k)
    for n in g.get("namesakes_not_subject", []):
        namesakes.add(acct_key(n["platform"], n.get("handle"), n.get("url"), n.get("id")))
    return {"raw": g, "confirmed": confirmed, "bootstrapped": bootstrapped, "namesakes": namesakes}


def load_runs(subject=None):
    out = []
    for rj in sorted(RUNS.glob("*/result.json")):
        try:
            r = json.loads(rj.read_text())
        except Exception:
            continue
        if subject and r.get("subject") != subject:
            continue
        out.append(r)
    return out


def run_account_keys(run, verified_only=False):
    keys = set()
    for a in run.get("accounts", []):
        if verified_only and a.get("tier") != "verified":
            continue
        keys.add(acct_key(a.get("platform"), a.get("handle"), a.get("url")))
    # emails surface as facts field=email or accounts platform=email
    for f in run.get("facts", []):
        if "email" in norm(f.get("field")) and f.get("value"):
            if verified_only and f.get("tier") != "verified":
                continue
            keys.add(acct_key("email", value=f["value"]))
    return keys


def score_subject(subject):
    gold = load_gold(subject)
    if not gold:
        print(f"!! no gold set at _gold/{subject}.json — cannot score. Create it first.")
        return None
    runs = load_runs(subject)
    gold_all = gold["confirmed"] | gold["bootstrapped"]
    found_any, found_verified = set(), set()
    for r in runs:
        found_any |= run_account_keys(r, verified_only=False)
        found_verified |= run_account_keys(r, verified_only=True)

    recall_conf = (len(gold["confirmed"] & found_any) / len(gold["confirmed"])) if gold["confirmed"] else None
    hard_fp = found_verified & gold["namesakes"]
    unlabeled_verified = found_verified - gold_all - gold["namesakes"]
    verified_in_gold = found_verified & gold_all

    # Brier / ECE over labeled confidences
    labeled = []
    for r in runs:
        for a in r.get("accounts", []):
            c = a.get("confidence")
            if not isinstance(c, (int, float)):
                continue
            k = acct_key(a.get("platform"), a.get("handle"), a.get("url"))
            if k in gold_all:
                labeled.append((c, 1))
            elif k in gold["namesakes"]:
                labeled.append((c, 0))
    brier = round(sum((c - y) ** 2 for c, y in labeled) / len(labeled), 4) if len(labeled) >= 5 else None

    card = {
        "subject": subject, "runs_scored": len(runs),
        "gold_confirmed": len(gold["confirmed"]), "gold_bootstrapped": len(gold["bootstrapped"]),
        "gold_namesakes": len(gold["namesakes"]),
        "recall_of_confirmed_gold": recall_conf,
        "verified_matching_gold": len(verified_in_gold),
        "hard_false_positives": sorted(hard_fp),
        "unlabeled_verified": len(unlabeled_verified),
        "brier": brier, "labeled_confidences": len(labeled),
        "small_gold_warning": len(gold_all) < 8,
    }
    print(f"\n=== SCORECARD: {subject} ===")
    print(json.dumps(card, indent=2))
    if card["small_gold_warning"]:
        print("\n⚠  GOLD IS SMALL (<8). Recall is meaningful; precision is NOT reported because a tiny")
        print("   gold makes it misleading — most true accounts simply aren't in gold yet. Grow the gold,")
        print("   then precision becomes trustworthy. hard_false_positives (verified hits that match a")
        print("   KNOWN namesake) are always meaningful and must be zero.")
    if hard_fp:
        print(f"\n❌ HARD FALSE POSITIVES (verified, but a known different person): {sorted(hard_fp)}")
    if brier is None:
        print(f"\n   Brier/ECE: n/a (only {len(labeled)} labeled confidences; need >=5).")
    (ROOT / "_results").mkdir(exist_ok=True)
    (ROOT / "_results" / f"score_{subject}.json").write_text(json.dumps(card, indent=2))
    return card


def _ledger_row(run):
    m = run.get("metrics", {})
    return ("| {rid} | {tech} | {layer} | {auth} | {ev}/{ie} edges · {av}/{at} accts | "
            "{fa} facts, {bl} blk, {dm} demoted, {wt}s | ${co} | {ver} |").format(
        rid=run.get("run_id", "?"), tech=run.get("technique", "?"), layer=(run.get("layer", "?") or "?")[0],
        auth=run.get("auth_mode", "?"), ev=m.get("edges_verified", 0), ie=m.get("interaction_edges", 0),
        av=m.get("accounts_verified", 0), at=m.get("accounts_total", 0), fa=m.get("facts", 0),
        bl=m.get("blocks", 0), dm=m.get("demotions", 0), wt=m.get("wall_time_s", "?"),
        co=m.get("cost_usd", 0), ver=(run.get("verdict") or "").replace("|", "/")[:60])


def build_ledger():
    runs = load_runs()
    header = ("<!-- AUTO-GENERATED by score.py --emit-ledger. DO NOT EDIT BY HAND. -->\n"
              "# EVAL_LEDGER_AUTO — machine-emitted from runs/*/result.json\n\n"
              "Every row is derived from a run's recorded metrics. No number here is typed by a human.\n"
              "Regenerate: `python score.py --emit-ledger`. CI drift check: `python score.py --check`.\n\n"
              "| run_id | technique | L | auth | edges · accounts | facts/blocks/demoted/time | cost | verdict |\n"
              "|---|---|---|---|---|---|---|---|\n")
    body = "\n".join(_ledger_row(r) for r in runs)
    return header + body + "\n"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--subject")
    ap.add_argument("--emit-ledger", action="store_true")
    ap.add_argument("--check", action="store_true")
    args = ap.parse_args()

    if args.emit_ledger:
        AUTO_LEDGER.write_text(build_ledger())
        print(f"wrote {AUTO_LEDGER} ({len(load_runs())} runs)")
    if args.check:
        current = AUTO_LEDGER.read_text() if AUTO_LEDGER.exists() else ""
        fresh = build_ledger()
        if current.strip() != fresh.strip():
            print("❌ LEDGER DRIFT: EVAL_LEDGER_AUTO.md is stale. Run `python score.py --emit-ledger`.")
            sys.exit(1)
        print("✓ ledger is up to date with runs/")
    if args.subject:
        score_subject(args.subject)
    if not (args.emit_ledger or args.check or args.subject):
        ap.print_help()


if __name__ == "__main__":
    main()
