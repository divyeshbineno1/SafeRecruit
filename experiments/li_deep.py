#!/usr/bin/env python3
"""li_deep.py — LinkedIn extractor v2: intercept the authenticated Voyager API for STRUCTURED data.

With the full cookie jar the browser calls /voyager/api/... which returns positions, education, skills,
and related people as JSON — far cleaner than DOM scraping. We visit the profile + its details sub-pages
to trigger those calls, then parse. Structured facts + (where a real tie exists) edges. Headful on :0.
Run: DISPLAY=:0 OBS_HEADFUL=1 ./venv/bin/python li_deep.py
"""
import json, re, pathlib, os
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

ROOT = pathlib.Path(__file__).resolve().parent
SECRETS = ROOT / ".secrets" / "cookies.json"
UA = ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) "
      "Chrome/125.0.0.0 Safari/537.36")
H = "example_user"


def jar():
    raw = json.loads(SECRETS.read_text()).get("linkedin", {})
    return {k: v for k, v in raw.items() if isinstance(v, str)} if isinstance(raw, dict) else {}


def walk(obj, pred, out, cap=400):
    if len(out) >= cap:
        return
    if isinstance(obj, dict):
        if pred(obj):
            out.append(obj)
        for v in obj.values():
            walk(v, pred, out, cap)
    elif isinstance(obj, list):
        for it in obj:
            walk(it, pred, out, cap)


def _dr(d):
    dr = d.get("dateRange") or {}
    s = (dr.get("start") or {}).get("year")
    e = (dr.get("end") or {}).get("year")
    return f"{s or '?'}–{e or 'present'}" if (s or e) else ""


def main():
    from playwright.sync_api import sync_playwright
    lj = jar()
    headful = os.environ.get("OBS_HEADFUL") == "1"
    with ExperimentRun("linkedin_deep", "D_DOCUMENTARY", "subject", auth_mode="session") as run:
        run.fact("cookie_names:linkedin", ",".join(sorted(lj)), tier=INFERRED)
        if "li_at" not in lj:
            run.unavailable("linkedin", "no_li_at"); return
        cap = []
        profile_dir = ROOT / "_li_profile"
        with sync_playwright() as p:
            args = ["--no-sandbox", "--disable-gpu", "--no-first-run", "--no-default-browser-check", "--disable-blink-features=AutomationControlled"]
            # PERSISTENT context: LinkedIn rotates lidc/JSESSIONID each visit; a persistent profile
            # keeps the refreshed cookies so reuse doesn't redirect-loop (the fixed-snapshot failure).
            ctx = p.chromium.launch_persistent_context(str(profile_dir), headless=not headful, timeout=60000,
                                                       args=args, user_agent=UA,
                                                       viewport={"width": 1440, "height": 1000}, locale="en-US")
            ctx.add_init_script("Object.defineProperty(navigator,'webdriver',{get:()=>undefined})")
            ctx.add_cookies([{"name": k, "value": v, "domain": ".linkedin.com", "path": "/", "secure": True, "sameSite": "None"} for k, v in lj.items()])
            page = ctx.pages[0] if ctx.pages else ctx.new_page()

            def on_resp(r):
                if "voyager/api" in r.url or "graphql" in r.url:
                    try:
                        if "json" in r.headers.get("content-type", ""):
                            cap.append(r.json())
                    except Exception:
                        pass
            page.on("response", on_resp)
            with run.span("linkedin_deep"):
                # warm the session once (lets LinkedIn set fresh lidc into the persistent profile)
                try:
                    page.goto("https://www.linkedin.com/feed/", wait_until="domcontentloaded", timeout=45000)
                    page.wait_for_timeout(5000)
                except Exception as e:
                    run.event("nav_warn", data={"path": "/feed/", "err": repr(e)[:100]}, level="warn")
                for path in (f"/in/{H}/", f"/in/{H}/details/experience/", f"/in/{H}/details/education/",
                             f"/in/{H}/details/skills/"):
                    try:
                        page.goto(f"https://www.linkedin.com{path}", wait_until="domcontentloaded", timeout=45000)
                        page.wait_for_timeout(6000)
                        page.mouse.wheel(0, 2500); page.wait_for_timeout(2500)
                    except Exception as e:
                        run.event("nav_warn", data={"path": path, "err": repr(e)[:100]}, level="warn")
                try: page.screenshot(path=str(run.dir / "artifacts" / "linkedin_deep.png"), full_page=True)
                except Exception: pass
                run.event("artifact", data={"name": "linkedin_deep.png"})
            ctx.close()

        run.fact("voyager_responses_captured", len(cap), tier=INFERRED)
        if not cap:
            run.unavailable("linkedin_voyager", "no_voyager_json (session/challenge?)")

        # ---- positions ----
        positions = []
        for j in cap:
            walk(j, lambda d: isinstance(d, dict) and d.get("title") and (d.get("companyName") or d.get("companyUrn")), positions)
        seen = set()
        for d in positions:
            key = (d.get("title"), d.get("companyName"))
            if key in seen or not d.get("companyName"):
                continue
            seen.add(key)
            corr = ["identity_declared"]  # from his own authenticated profile
            run.fact(f"li_experience:{d.get('companyName')}",
                     f"{d.get('title')} @ {d.get('companyName')} {_dr(d)} {(d.get('locationName') or '')}".strip(),
                     tier=REPORTED, source_url=f"https://linkedin.com/in/{H}", signals=corr)
        run.fact("li_positions_found", len(seen), tier=REPORTED)

        # ---- education ----
        edus = []
        for j in cap:
            walk(j, lambda d: isinstance(d, dict) and d.get("schoolName"), edus)
        eseen = set()
        for d in edus:
            if d.get("schoolName") in eseen:
                continue
            eseen.add(d.get("schoolName"))
            run.fact(f"li_education:{d.get('schoolName')}",
                     f"{d.get('degreeName') or ''} {d.get('fieldOfStudy') or ''} {_dr(d)}".strip(),
                     tier=REPORTED, source_url=f"https://linkedin.com/in/{H}", signals=["identity_declared"])
        run.fact("li_education_found", len(eseen), tier=REPORTED)

        # ---- skills ----
        skills = []
        for j in cap:
            walk(j, lambda d: isinstance(d, dict) and d.get("$type", "").endswith("Skill") and d.get("name"), skills)
        snames = sorted({s.get("name") for s in skills if s.get("name")})
        if snames:
            run.fact("li_skills", ", ".join(snames[:40]), tier=REPORTED)

        # ---- related people (people also viewed / browsemap) -> associate facts (not interaction edges) ----
        minis = []
        for j in cap:
            walk(j, lambda d: isinstance(d, dict) and d.get("firstName") and d.get("lastName") and d.get("occupation"), minis)
        rel = []
        rseen = set()
        for m in minis:
            nm = f"{m.get('firstName')} {m.get('lastName')}"
            if nm in rseen or nm.lower().startswith("subject"):
                continue
            rseen.add(nm)
            rel.append(f"{nm} — {m.get('occupation')[:60]}")
        for r in rel[:20]:
            run.fact("li_related_person", r, tier=INFERRED, source_url=f"https://linkedin.com/in/{H}")
        run.fact("li_related_count", len(rel), tier=REPORTED)

        # ---- headline / about / location / connections from the profile object ----
        for j in cap:
            profs = []
            walk(j, lambda d: isinstance(d, dict) and d.get("headline") and (d.get("firstName") or d.get("publicIdentifier")), profs)
            for pr in profs[:1]:
                for f, k in (("li_headline", "headline"), ("li_summary", "summary"),
                             ("li_location", "geoLocationName"), ("li_industry", "industryName")):
                    if pr.get(k):
                        run.fact(f, str(pr[k])[:400], tier=REPORTED, source_url=f"https://linkedin.com/in/{H}")

        m = run.metrics()
        run.account("linkedin", f"https://www.linkedin.com/in/{H}/", handle=H,
                    tier=VERIFIED, corroboration=["identity_declared", "name_match"], source_category="social")
        print(json.dumps({"run_id": run.run_id, "voyager": len(cap), "positions": len(seen), "education": len(eseen), **m}, indent=2))
        print("RUN_DIR:", run.dir)


if __name__ == "__main__":
    main()
