#!/usr/bin/env python3
"""ig_info.py — pull a creator/business account's PUBLIC contact fields from IG's user-info endpoint
via the operator's page session (what Toutatis does, but against current IG). Read-only, no notify.
Env: IG_UID, IG_HANDLE, SUBJECT_KEY."""
import json, os, pathlib
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

ROOT = pathlib.Path(__file__).resolve().parent
SECRETS = ROOT / ".secrets" / "cookies.json"
UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Safari/537.36"
UID = os.environ.get("IG_UID", "1000000000")
HANDLE = os.environ.get("IG_HANDLE", "example_user")
KEY = os.environ.get("SUBJECT_KEY", "subject")
INFO_JS = ("async (uid) => { try { const csrf=(document.cookie.match(/csrftoken=([^;]+)/)||[])[1]||'';"
           " const r=await fetch(`/api/v1/users/${uid}/info/`,{headers:{'x-ig-app-id':'936619743392459','x-csrftoken':csrf},credentials:'include'});"
           " return r.ok?await r.json():{_status:r.status}; } catch(e){return {_err:String(e)};} }")


def jar():
    d = json.loads(SECRETS.read_text()).get("instagram", {})
    return {k: v for k, v in d.items() if isinstance(v, str)}


def main():
    from playwright.sync_api import sync_playwright
    ig = jar()
    with ExperimentRun("ig_contact", "A_ANCHOR", KEY, auth_mode="session") as run:
        if "sessionid" not in ig:
            run.unavailable("ig", "no_sessionid"); return
        with sync_playwright() as p:
            try: b = p.chromium.launch(headless=True, channel="chromium", args=["--no-sandbox", "--disable-gpu"])
            except Exception: b = p.chromium.launch(headless=True, args=["--no-sandbox", "--disable-gpu"])
            ctx = b.new_context(user_agent=UA, locale="en-US")
            ctx.add_cookies([{"name": k, "value": v, "domain": ".instagram.com", "path": "/", "secure": True, "sameSite": "None"} for k, v in ig.items()])
            page = ctx.new_page()
            page.goto(f"https://www.instagram.com/{HANDLE}/", wait_until="domcontentloaded", timeout=45000)
            page.wait_for_timeout(4000)
            info = page.evaluate(INFO_JS, UID)
            ctx.close(); b.close()
        u = (info or {}).get("user", {}) if isinstance(info, dict) else {}
        if not u:
            run.unavailable("ig_info", f"no_user ({info if isinstance(info, dict) else 'bad'})")
            print("NO user info:", info if isinstance(info, dict) else "bad"); return
        contact_fields = ("public_email", "public_phone_number", "contact_phone_number", "public_phone_country_code",
                          "business_email", "business_phone_number", "address_street", "city_name", "zip",
                          "latitude", "longitude", "whatsapp_number", "external_url", "external_lynx_url")
        out = {}
        for k in contact_fields:
            if u.get(k):
                out[k] = u[k]
                strong = k in ("public_email", "public_phone_number", "business_email", "whatsapp_number")
                run.fact(f"ig_info:{k}", u[k], tier=VERIFIED if strong else REPORTED, source_url=f"https://instagram.com/{HANDLE}", signals=["identity_declared"] if strong else None)
        for k in ("full_name", "category", "is_business", "account_type", "biography"):
            if u.get(k) is not None:
                run.fact(f"ig_{k}", u[k], tier=REPORTED)
        print("CONTACT FIELDS:", json.dumps(out, indent=2) if out else "(none public — no exposed email/phone/address)")
        print("meta:", {k: u.get(k) for k in ("full_name", "category", "is_business", "account_type")})
        print("RUN_DIR:", run.dir)


if __name__ == "__main__":
    main()
