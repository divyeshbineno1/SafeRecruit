#!/usr/bin/env python3
"""li_contact.py — pull the LinkedIn Contact-Info overlay via CDP (email / PHONE / websites / twitter).

LinkedIn's contact-info panel often carries a personal email, a PHONE number, personal websites, and
a Twitter handle — shared with connections. We read it through the operator's OWN logged-in browser
(connect_over_cdp), so it's account-safe. Intercepts the profileContactInfo Voyager response (clean)
and falls back to the modal DOM. Phone becomes a NEW anchor for reverse phone-OSINT.
Run: DISPLAY=:0 CDP_URL=http://localhost:9222 ./venv/bin/python li_contact.py
"""
import json, os, re
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

H = os.environ.get("OSINT_HANDLE", "example_user")
CDP = os.environ.get("CDP_URL", "http://localhost:9222")


def walk(o, pred, out):
    if isinstance(o, dict):
        if pred(o): out.append(o)
        for v in o.values(): walk(v, pred, out)
    elif isinstance(o, list):
        for it in o: walk(it, pred, out)


def main():
    from playwright.sync_api import sync_playwright
    with ExperimentRun("linkedin_contact", "A_ANCHOR", "subject", auth_mode="session") as run:
        cap = []
        with sync_playwright() as p:
            try:
                b = p.chromium.connect_over_cdp(CDP, timeout=15000)
            except Exception as e:
                run.unavailable("linkedin_contact", f"cannot_connect:{type(e).__name__}"); print("CDP connect failed"); return
            ctx = b.contexts[0] if b.contexts else b.new_context()
            page = ctx.new_page()
            page.on("response", lambda r: (cap.append(r.json()) if ("profileContactInfo" in r.url and "json" in r.headers.get("content-type", "")) else None))
            try:
                with run.span("contact_info"):
                    page.goto(f"https://www.linkedin.com/in/{H}/overlay/contact-info/", wait_until="domcontentloaded", timeout=45000)
                    page.wait_for_timeout(7000)
                    try: page.screenshot(path=str(run.dir / "artifacts" / "linkedin_contact.png"), full_page=False)
                    except Exception: pass
                    run.event("artifact", data={"name": "linkedin_contact.png"})
                    body = ""
                    try:
                        modal = page.query_selector("div.artdeco-modal, section.pv-contact-info, [aria-label*='Contact']")
                        body = (modal.inner_text() if modal else (page.query_selector("main") or page.query_selector("body")).inner_text())
                    except Exception: pass
                    # structured from Voyager profileContactInfo
                    got = {"emails": set(), "phones": set(), "websites": set(), "twitter": set()}
                    for j in cap:
                        ci = []
                        walk(j, lambda d: isinstance(d, dict) and ("emailAddress" in d or "phoneNumbers" in d or "websites" in d or "twitterHandles" in d), ci)
                        for d in ci:
                            if isinstance(d.get("emailAddress"), str): got["emails"].add(d["emailAddress"])
                            elif isinstance(d.get("emailAddress"), dict) and d["emailAddress"].get("emailAddress"): got["emails"].add(d["emailAddress"]["emailAddress"])
                            for ph in d.get("phoneNumbers", []) or []:
                                num = ph.get("number") or (ph.get("phoneNumber") or {}).get("number")
                                if num: got["phones"].add(str(num))
                            for w in d.get("websites", []) or []:
                                if w.get("url"): got["websites"].add(w["url"])
                            for t in d.get("twitterHandles", []) or []:
                                if t.get("name"): got["twitter"].add(t["name"])
                    # DOM fallback: mailto:, tel:, phone/url patterns in the modal text
                    for m in re.findall(r'mailto:([^\s"\'<>]+)', page.content()): got["emails"].add(m)
                    for m in re.findall(r'tel:([+\d][\d\s().-]{6,})', page.content()): got["phones"].add(m.strip())
                    for m in re.findall(r'(\+?\d[\d\s().\-]{8,}\d)', body):  # phones shown as text
                        digits = re.sub(r'\D', '', m)
                        if 9 <= len(digits) <= 15: got["phones"].add(m.strip())
                    # record
                    for e in got["emails"]:
                        run.account("email", f"mailto:{e}", handle=e, tier=VERIFIED, corroboration=["identity_declared"], source_category="identity")
                    for ph in got["phones"]:
                        run.fact("linkedin_phone", ph, tier=VERIFIED, source_url=f"https://linkedin.com/in/{H}", signals=["identity_declared"])
                        run.account("phone", f"tel:{re.sub(chr(92)+'D','',ph)}", handle=ph, tier=VERIFIED, corroboration=["identity_declared"], source_category="identity")
                    for w in got["websites"]:
                        run.fact("linkedin_website", w, tier=REPORTED, source_url=f"https://linkedin.com/in/{H}")
                    for t in got["twitter"]:
                        run.fact("linkedin_twitter", t, tier=REPORTED, source_url=f"https://linkedin.com/in/{H}")
                    run.fact("contact_summary", json.dumps({k: sorted(v) for k, v in got.items()}), tier=REPORTED)
            finally:
                try: page.close()
                except Exception: pass
        print(json.dumps({"run_id": run.run_id, **run.metrics()}, indent=2))
        print("RUN_DIR:", run.dir)


if __name__ == "__main__":
    main()
