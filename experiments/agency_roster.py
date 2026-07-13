#!/usr/bin/env python3
"""agency_roster.py — render a PUBLIC talent-agency roster (openly available, self-published) and extract
the talent listing. No login/session — a public marketing page. Logs through obs.py (timestamped).
Looks for the subject's professional listing (a fuller name/bio) + the roster (her professional peers).
Env: ROSTER_URL, SUBJECT_NAME_HINT, SUBJECT_KEY."""
import json, re, os, pathlib
from datetime import datetime, timezone
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

ROOT = pathlib.Path(__file__).resolve().parent
UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Safari/537.36"
URLS = os.environ.get("ROSTER_URLS", "https://www.limitlessgreenz.com/talent,https://www.limitlessgreenz.com/talents,https://www.limitlessgreenz.com/artists").split(",")
HINT = os.environ.get("SUBJECT_NAME_HINT", "subject")
KEY = os.environ.get("SUBJECT_KEY", "subject")


def tsz(): return datetime.now(timezone.utc).isoformat()


def main():
    from playwright.sync_api import sync_playwright
    with ExperimentRun("agency_roster", "D_DOCUMENTARY", KEY, auth_mode="anonymous") as run:
        def log(m):
            line = f"[{tsz()}] {m}"; print(line); (run.dir / "run.log").open("a").write(line + "\n"); run.event("log", data={"msg": m})
        log(f"AGENCY ROSTER (public, openly-available) · urls={URLS}")
        with sync_playwright() as p:
            b = p.chromium.launch(headless=True, args=["--no-sandbox", "--disable-gpu"])
            ctx = b.new_context(user_agent=UA, viewport={"width": 1440, "height": 2200}, locale="en-US")
            page = ctx.new_page()
            found_any = False
            for url in URLS:
                try:
                    r = page.goto(url, wait_until="domcontentloaded", timeout=45000)
                    page.wait_for_timeout(5000)
                    for _ in range(4):
                        page.mouse.wheel(0, 2000); page.wait_for_timeout(1200)
                except Exception as e:
                    run.unavailable(url, f"nav_error:{type(e).__name__}"); continue
                status = r.status if r else "?"
                if r and r.status == 404:
                    run.unavailable(url, "404"); continue
                found_any = True
                try: page.screenshot(path=str(run.dir / "artifacts" / f"roster_{URLS.index(url)}.png"), full_page=True)
                except Exception: pass
                html = page.content()
                text = ""
                try:
                    main_el = page.query_selector("main") or page.query_selector("body")
                    text = main_el.inner_text() if main_el else ""
                except Exception: pass
                # talent names: headings + img alts + links to talent pages
                names = set()
                for sel in ("h1", "h2", "h3", "h4", ".talent-name", "[class*='name']"):
                    try:
                        for el in page.query_selector_all(sel):
                            t = (el.inner_text() or "").strip()
                            if t and 3 <= len(t) <= 40 and re.match(r"^[A-Za-z][A-Za-z .'_-]+$", t):
                                names.add(t)
                    except Exception: pass
                for a in re.findall(r'alt="([^"]{3,40})"', html):
                    if re.match(r"^[A-Za-z][A-Za-z .'_-]+$", a): names.add(a.strip())
                talent_links = sorted(set(re.findall(r'href="(/talent[^"#?]*|/artist[^"#?]*)"', html)))
                run.fact(f"roster_status:{url}", str(status), tier=REPORTED, source_url=url)
                run.fact(f"roster_names:{url}", ", ".join(sorted(names)[:60]) or "(none extracted)", tier=REPORTED, source_url=url)
                run.fact(f"roster_talent_links:{url}", ", ".join(talent_links[:40]) or "(none)", tier=REPORTED, source_url=url)
                # subject present?
                present = HINT.lower() in html.lower() or HINT.lower() in text.lower()
                run.fact(f"roster_subject_present:{url}", present, tier=VERIFIED if present else REPORTED, source_url=url)
                if present:
                    ctx_snip = ""
                    m = re.search(rf"(.{{0,80}}{re.escape(HINT)}.{{0,120}})", text, re.I)
                    if m: ctx_snip = m.group(1)
                    run.fact("roster_subject_context", ctx_snip[:200], tier=REPORTED, source_url=url)
                log(f"{url} [{status}]: {len(names)} names, {len(talent_links)} talent-links, subject_present={present}")
            ctx.close(); b.close()
        m = run.metrics()
        log(f"DONE · facts={m['facts']} · any_page_rendered={found_any}")
        print("RUN_DIR:", run.dir)


if __name__ == "__main__":
    main()
