#!/usr/bin/env python3
"""li_cold.py — LinkedIn, HEADFUL + COLD (no /feed warm-up, which caused the redirect loop).

The warm-nav (/feed first) redirect-looped with li_at-only. Try going straight to the profile in a
real headed browser. If it still blanks/loops, li_at ALONE is insufficient -> need the full LinkedIn
cookie set (JSESSIONID/bcookie/lidc). Honest either way; the full-page screenshot is the proof.
Run: DISPLAY=:0 OBS_HEADFUL=1 ./venv/bin/python li_cold.py
"""
import json, re, pathlib, os
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

ROOT = pathlib.Path(__file__).resolve().parent
SECRETS = ROOT / ".secrets" / "cookies.json"
UA = ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) "
      "Chrome/125.0.0.0 Safari/537.36")
HANDLE = "example_user"


def jar():
    raw = json.loads(SECRETS.read_text()).get("linkedin", {})
    return {k: v for k, v in raw.items() if isinstance(v, str)} if isinstance(raw, dict) else {}


def main():
    from playwright.sync_api import sync_playwright
    lj = jar()
    headful = os.environ.get("OBS_HEADFUL") == "1"
    with ExperimentRun("linkedin_cold", "C_BEHAVIORAL", "subject", auth_mode="session") as run:
        run.fact("cookie_names:linkedin", ",".join(sorted(lj)), tier=INFERRED)
        run.fact("mode", "headful" if headful else "headless", tier=INFERRED)
        with sync_playwright() as p:
            args = ["--no-sandbox", "--disable-gpu", "--no-first-run", "--no-default-browser-check", "--disable-blink-features=AutomationControlled"]
            b = p.chromium.launch(headless=not headful, timeout=60000, args=args)
            ctx = b.new_context(user_agent=UA, viewport={"width": 1440, "height": 1000}, locale="en-US")
            ctx.add_init_script("Object.defineProperty(navigator,'webdriver',{get:()=>undefined})")
            ctx.add_cookies([{"name": k, "value": v, "domain": ".linkedin.com", "path": "/", "secure": True, "sameSite": "None"} for k, v in lj.items()])
            page = ctx.new_page()
            with run.span("linkedin_cold_profile"):
                try:
                    page.goto(f"https://www.linkedin.com/in/{HANDLE}/", wait_until="domcontentloaded", timeout=45000)
                    page.wait_for_timeout(9000)
                    for _ in range(5):
                        page.mouse.wheel(0, 1800); page.wait_for_timeout(1500)
                except Exception as e:
                    run.event("nav_warn", data={"err": repr(e)[:140]}, level="warn")
                try: page.screenshot(path=str(run.dir / "artifacts" / "linkedin_cold.png"), full_page=True)
                except Exception: pass
                run.event("artifact", data={"name": "linkedin_cold.png"})
                url = page.url.lower()
                html = ""
                try: html = page.content()
                except Exception: pass
                too_many = "redirected you too many times" in html.lower() or "err_too_many_redirects" in html.lower()
                if "authwall" in url or "/login" in url or "authwall" in html.lower()[:6000] or too_many:
                    run.unavailable(f"linkedin:{HANDLE}", f"{'redirect_loop' if too_many else 'authwall'}:{url[:60]} — li_at alone insufficient; need full cookie set")
                    ctx.close(); b.close()
                    print(json.dumps({"run_id": run.run_id, **run.metrics()}, indent=2)); return
                name = title = body = ""
                try:
                    title = page.title()
                    h1 = page.query_selector("h1")
                    name = (h1.inner_text().strip() if h1 else "")
                    main_el = page.query_selector("main") or page.query_selector("body")
                    body = (main_el.inner_text() if main_el else "")
                except Exception: pass
                src = f"https://linkedin.com/in/{HANDLE}"
                run.fact("linkedin_title", title[:160], tier=REPORTED, source_url=src)
                run.fact("linkedin_body_chars", len(body), tier=REPORTED, source_url=src)
                if name:
                    run.fact("linkedin_name", name[:120], tier=REPORTED, source_url=src)
                lines = [l.strip() for l in body.splitlines() if l.strip()]
                if name in lines and lines.index(name) + 1 < len(lines):
                    run.fact("linkedin_headline", lines[lines.index(name) + 1][:180], tier=REPORTED, source_url=src)
                for kw, field in (("Penn State", "edu"), ("KPMG", "exp_kpmg"), ("Tenra", "exp_tenra"),
                                  ("Experience", "has_experience"), ("Education", "has_education")):
                    if kw.lower() in body.lower():
                        run.fact(f"linkedin_{field}", kw, tier=REPORTED, source_url=src)
                rendered = bool(name) and "subject" in (name + title).lower()
                run.account("linkedin", src + "/", handle=HANDLE, tier=VERIFIED if rendered else REPORTED,
                            corroboration=["identity_declared", "name_match"] if rendered else ["identity_declared"], source_category="social")
                if not rendered:
                    run.unavailable(f"linkedin:{HANDLE}", f"blank_shell(body={len(body)}chars) — li_at insufficient")
            ctx.close(); b.close()
        print(json.dumps({"run_id": run.run_id, **run.metrics()}, indent=2))
        print("RUN_DIR:", run.dir)


if __name__ == "__main__":
    main()
