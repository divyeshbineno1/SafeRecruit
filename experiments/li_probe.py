#!/usr/bin/env python3
"""li_probe.py — LinkedIn-only warm-navigation probe (highest-value recruiting source).

The cold profile hit returned a blank shell with li_at-only. Try a WARM nav: load /feed/ first to
establish the app session, then the profile — often enough for the SSR/hydration to fire. LinkedIn-only
so we don't re-hit IG's rate limit. Honest: if it still walls, we log the exact blocker + cookies needed.
"""
import json, re, pathlib, os
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

HEADLESS = os.environ.get("OBS_HEADFUL") != "1"  # OBS_HEADFUL=1 on a machine with a display -> defeats LinkedIn headless block
ROOT = pathlib.Path(__file__).resolve().parent
SECRETS = ROOT / ".secrets" / "cookies.json"
UA = ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) "
      "Chrome/125.0.0.0 Safari/537.36")
HANDLE = "example_user"


def jar():
    raw = json.loads(SECRETS.read_text()).get("linkedin", {})
    if isinstance(raw, dict):
        return {k: v for k, v in raw.items() if isinstance(v, str)}
    if isinstance(raw, str):
        d = {}
        for p in raw.split(";"):
            if "=" in p:
                k, v = p.strip().split("=", 1); d[k.strip()] = v.strip()
        return d or {"li_at": raw}
    return {}


def main():
    from playwright.sync_api import sync_playwright
    lj = jar()
    with ExperimentRun("linkedin_warm_session", "C_BEHAVIORAL", "subject", auth_mode="session") as run:
        run.fact("cookie_names:linkedin", ",".join(sorted(lj)), tier=INFERRED)
        if not lj:
            run.unavailable("linkedin", "no_cookies"); return
        with sync_playwright() as p:
            b = p.chromium.launch(headless=HEADLESS, args=["--disable-blink-features=AutomationControlled", "--no-sandbox"])
            ctx = b.new_context(user_agent=UA, viewport={"width": 1366, "height": 900}, locale="en-US")
            ctx.add_init_script("Object.defineProperty(navigator,'webdriver',{get:()=>undefined})")
            ctx.add_cookies([{"name": k, "value": v, "domain": ".linkedin.com", "path": "/", "secure": True, "sameSite": "None"} for k, v in lj.items()])
            page = ctx.new_page()
            # 1) warm the session on the feed
            logged_in = False
            with run.span("linkedin_feed_warmup"):
                try:
                    page.goto("https://www.linkedin.com/feed/", wait_until="commit", timeout=45000)
                    page.wait_for_timeout(8000)
                except Exception as e:
                    run.event("nav_warn", data={"err": repr(e)[:120]}, level="warn")
                try: page.screenshot(path=str(run.dir / "artifacts" / "linkedin_feed.png"), full_page=False)
                except Exception: pass
                run.event("artifact", data={"name": "linkedin_feed.png"})
                url = page.url.lower()
                logged_in = not ("authwall" in url or "/login" in url or "/uas/login" in url or "/checkpoint" in url)
                run.fact("linkedin_feed_logged_in", logged_in, tier=VERIFIED if logged_in else REPORTED, source_url=page.url)
                if not logged_in:
                    run.unavailable("linkedin_feed", f"not_logged_in:{url[:70]} (li_at insufficient — need full cookie set incl JSESSIONID/bcookie/lidc)")
            # 2) navigate to the profile from within the warmed app
            with run.span("linkedin_profile"):
                try:
                    page.goto(f"https://www.linkedin.com/in/{HANDLE}/", wait_until="commit", timeout=45000)
                    page.wait_for_timeout(9000)
                    page.mouse.wheel(0, 2500); page.wait_for_timeout(3000)  # trigger lazy sections
                except Exception as e:
                    run.event("nav_warn", data={"err": repr(e)[:120]}, level="warn")
                try: page.screenshot(path=str(run.dir / "artifacts" / "linkedin_profile.png"), full_page=True)
                except Exception: pass
                run.event("artifact", data={"name": "linkedin_profile.png"})
                url = page.url.lower()
                html = ""
                try: html = page.content()
                except Exception: pass
                if "authwall" in url or "/login" in url or "authwall" in html.lower()[:6000]:
                    run.unavailable(f"linkedin_profile:{HANDLE}", f"authwall:{url[:70]}"); ctx.close(); b.close(); return
                name = title = body = ""
                try:
                    title = page.title()
                    h1 = page.query_selector("h1")
                    name = (h1.inner_text().strip() if h1 else "")
                    main = page.query_selector("main") or page.query_selector("body")
                    body = (main.inner_text()[:4000] if main else "")
                except Exception: pass
                src = f"https://linkedin.com/in/{HANDLE}"
                run.fact("linkedin_title", title[:160], tier=REPORTED, source_url=src)
                if name: run.fact("linkedin_name", name[:120], tier=REPORTED, source_url=src)
                # capture the top-card headline (line after the name) + section keyword hits
                lines = [l.strip() for l in body.splitlines() if l.strip()]
                if name in lines:
                    i = lines.index(name)
                    if i + 1 < len(lines):
                        run.fact("linkedin_headline", lines[i + 1][:160], tier=REPORTED, source_url=src)
                for kw, field in (("Penn State", "edu_hit"), ("KPMG", "exp_hit"), ("Tenra", "current_hit"),
                                  ("Microsoft", "ms_hit"), ("Experience", "has_experience_section"),
                                  ("Education", "has_education_section")):
                    if kw.lower() in body.lower():
                        run.fact("linkedin_" + field, kw, tier=REPORTED, source_url=src)
                rendered = bool(name) and "subject" in (name + title).lower()
                run.account("linkedin", src + "/", handle=HANDLE, tier=VERIFIED if rendered else REPORTED,
                            corroboration=["identity_declared", "name_match"] if rendered else ["identity_declared"], source_category="social")
                if not rendered:
                    run.unavailable(f"linkedin_profile:{HANDLE}", "shell_no_name (JS-gated even warm; needs full cookie set/headful)")
            ctx.close(); b.close()
        m = run.metrics()
        print(json.dumps({"run_id": run.run_id, "logged_in": logged_in, **m}, indent=2))
        print("RUN_DIR:", run.dir)


if __name__ == "__main__":
    main()
