#!/usr/bin/env python3
"""presence_sweep.py — email-OSINT (holehe) + username-enum (maigret) for max presence/alias coverage.

Now that git-mining gave us his REAL emails (subject@example.com, subject@example.com) and a strong
new alias stem (example_user), sweep them:
  • holehe  : email -> which platforms it's REGISTERED on (invisible to handle scans — Spotify/Twitter/etc.)
  • maigret : username -> claimed accounts across 500+ sites (handle-equality only -> tiered inferred)
KEEP-ALL, badge honestly. Email-registration = email_match (one signal -> reported). Handle-equality -> inferred.
"""
import json, subprocess, pathlib, re
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

ROOT = pathlib.Path(__file__).resolve().parent
EMAILS = ["subject@example.com", "subject@example.com", "subject@example.com"]
ALIASES = ["example_user", "example_user"]


def main():
    with ExperimentRun("presence_sweep", "E_ALIAS_CORRELATION", "subject", auth_mode="anonymous") as run:
        # ---- holehe: email -> registered platforms ----
        for em in EMAILS:
            with run.span(f"holehe:{em}"):
                try:
                    p = subprocess.run(["./venv/bin/holehe", "--only-used", "--no-color", em],
                                       cwd=str(ROOT), capture_output=True, text=True, timeout=360)
                except Exception as e:
                    run.unavailable(f"holehe:{em}", f"error:{type(e).__name__}"); continue
                used = []
                for line in p.stdout.splitlines():
                    s = line.strip()
                    m = re.match(r"\[\+\]\s+(\S+)", s)
                    if m:
                        site = m.group(1)
                        used.append(site)
                        run.account(site, f"https://{site}", handle=em, tier=REPORTED,
                                    corroboration=["email_match"], source_category="social")
                run.fact(f"holehe_registered:{em}", ",".join(used) or "(none/rate-limited)", tier=REPORTED)

        # ---- maigret: username -> claimed accounts ----
        outdir = run.dir / "artifacts" / "maigret"
        outdir.mkdir(parents=True, exist_ok=True)
        for h in ALIASES:
            with run.span(f"maigret:{h}"):
                try:
                    subprocess.run(["./venv/bin/maigret", h, "--no-recursion", "--timeout", "15",
                                    "--retries", "1", "--json", "simple", "-fo", str(outdir)],
                                   cwd=str(ROOT), timeout=300, capture_output=True)
                except Exception as e:
                    run.unavailable(f"maigret:{h}", f"error:{type(e).__name__}"); continue
                claimed = []
                for jf in outdir.glob(f"*{h}*.json"):
                    try:
                        data = json.loads(jf.read_text())
                    except Exception:
                        continue
                    for site, info in data.items():
                        if isinstance(info, dict) and info.get("status", {}).get("status") == "Claimed":
                            url = info.get("url_user") or info.get("url", "")
                            claimed.append(f"{site}:{url}")
                            run.account(site.lower(), url, handle=h, tier=INFERRED,
                                        corroboration=["name_match"], source_category="social")
                run.fact(f"maigret_claimed:{h}", str(len(claimed)), tier=INFERRED)
        print(json.dumps({"run_id": run.run_id, **run.metrics()}, indent=2))


if __name__ == "__main__":
    main()
