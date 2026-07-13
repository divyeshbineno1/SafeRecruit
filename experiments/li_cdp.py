#!/usr/bin/env python3
"""li_cdp.py — SAFE LinkedIn read via connectOverCDP to the operator's OWN running browser.

The safe way to use a personal LinkedIn session (researched, 2026): do NOT inject li_at into a fresh
automated browser — that is a new device/fingerprint + a second concurrent session, which LinkedIn's
account-security treats as takeover and responds to by rotating the session (logging the user out).
Instead, ATTACH to the user's already-logged-in browser over the DevTools protocol: same session,
fingerprint, device, IP — LinkedIn sees nothing new.

SETUP (user runs on their machine, keeping their LinkedIn login):
    # quit Brave normally first (so the profile isn't locked), then:
    brave-browser --remote-debugging-port=9222 --restore-last-session &
    # (or a throwaway copy:  brave-browser --user-data-dir=/tmp/brave_cdp --remote-debugging-port=9222 & )
Then:  DISPLAY=:0 ./venv/bin/python li_cdp.py

DISCIPLINE (enforced below): ONE profile, human pacing, no rapid sub-page hops, never closes your
browser. This is the reusable, account-safe LinkedIn capability for the product going forward.
"""
import json, os, time, re
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

H = os.environ.get("OSINT_HANDLE", "example_user")
CDP = os.environ.get("CDP_URL", "http://localhost:9222")


def walk(obj, pred, out, cap=300):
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


def main():
    from playwright.sync_api import sync_playwright
    with ExperimentRun("linkedin_cdp", "D_DOCUMENTARY", "subject", auth_mode="session") as run:
        run.fact("cdp_url", CDP, tier=INFERRED)
        cap = []
        with sync_playwright() as p:
            try:
                browser = p.chromium.connect_over_cdp(CDP, timeout=15000)
            except Exception as e:
                run.unavailable("linkedin_cdp", f"cannot_connect:{type(e).__name__} — start Brave with --remote-debugging-port=9222 first")
                print("CONNECT FAILED — start your browser with:  brave-browser --remote-debugging-port=9222 &")
                return
            ctx = browser.contexts[0] if browser.contexts else browser.new_context()
            page = ctx.new_page()  # a NEW TAB in the user's real browser (shares their session)
            page.on("response", lambda r: (cap.append(r.json()) if (("voyager/api" in r.url or "graphql" in r.url) and "json" in r.headers.get("content-type", "")) else None))
            try:
                with run.span("linkedin_cdp_read"):
                    page.goto(f"https://www.linkedin.com/in/{H}/", wait_until="domcontentloaded", timeout=45000)
                    page.wait_for_timeout(9000)            # human dwell
                    for _ in range(5):
                        page.mouse.wheel(0, 1400); page.wait_for_timeout(2800)   # gentle scroll
                    try: page.screenshot(path=str(run.dir / "artifacts" / "linkedin_cdp.png"), full_page=True)
                    except Exception: pass
                    run.event("artifact", data={"name": "linkedin_cdp.png"})
                    url = page.url.lower()
                    if "authwall" in url or "/login" in url or "too many redirects" in (page.content()[:4000].lower()):
                        run.unavailable(f"linkedin:{H}", f"not_authenticated_in_browser:{url[:60]} — is Brave logged into LinkedIn?")
                    else:
                        title = page.title()
                        h1 = page.query_selector("h1")
                        name = (h1.inner_text().strip() if h1 else "")
                        main = page.query_selector("main") or page.query_selector("body")
                        body = (main.inner_text() if main else "")
                        run.fact("li_title", title[:160], tier=REPORTED)
                        run.fact("li_name", name[:120], tier=REPORTED)
                        run.fact("li_body_chars", len(body), tier=REPORTED)
                        for kw, f in (("Penn State", "li_edu"), ("KPMG", "li_kpmg"), ("Tenra", "li_tenra"), ("Dubai", "li_loc")):
                            if kw.lower() in body.lower():
                                run.fact(f, kw, tier=REPORTED)
                        # structured positions/education from Voyager (best-effort)
                        pos = []
                        for j in cap:
                            walk(j, lambda d: isinstance(d, dict) and d.get("title") and d.get("companyName"), pos)
                        seen = set()
                        for d in pos:
                            k = (d.get("title"), d.get("companyName"))
                            if k in seen: continue
                            seen.add(k)
                            run.fact(f"li_experience:{d['companyName']}", f"{d['title']} @ {d['companyName']}", tier=REPORTED, signals=["identity_declared"])
                        run.fact("li_positions", len(seen), tier=REPORTED)
                        run.fact("voyager_captured", len(cap), tier=INFERRED)
                        run.account("linkedin", f"https://www.linkedin.com/in/{H}/", handle=H, tier=VERIFIED,
                                    corroboration=["identity_declared", "name_match"], source_category="social")
            finally:
                try: page.close()      # close only OUR tab — never the user's browser
                except Exception: pass
        print(json.dumps({"run_id": run.run_id, "voyager": len(cap), **run.metrics()}, indent=2))
        print("RUN_DIR:", run.dir)


if __name__ == "__main__":
    main()
