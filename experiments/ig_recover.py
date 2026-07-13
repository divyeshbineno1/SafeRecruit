#!/usr/bin/env python3
"""ig_recover.py — IG account-recovery LOOKUP → masked email + masked phone (NO code sent).

The `users/lookup` endpoint returns obfuscated_email + obfuscated_phone_number + recovery options WITHOUT
sending anything (sending is a separate call). This is Toutatis's contact feature, done via the operator's
own page session against current IG. Masked hints (first/last chars of email, last 2 digits of phone) →
narrow/confirm her email → holehe/breach → full number. Read-only, no notify. Env: IG_HANDLE, SUBJECT_KEY.
"""
import json, os, pathlib
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

ROOT = pathlib.Path(__file__).resolve().parent
SECRETS = ROOT / ".secrets" / "cookies.json"
UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Safari/537.36"
HANDLE = os.environ.get("IG_HANDLE", "example_user")
KEY = os.environ.get("SUBJECT_KEY", "subject")
LOOKUP_JS = ("async (u) => { try {"
             " const csrf=(document.cookie.match(/csrftoken=([^;]+)/)||[])[1]||'';"
             " const body=new URLSearchParams({q:u});"
             " const r=await fetch('/api/v1/users/lookup/',{method:'POST',"
             " headers:{'x-ig-app-id':'936619743392459','x-csrftoken':csrf,'content-type':'application/x-www-form-urlencoded','x-requested-with':'XMLHttpRequest'},"
             " credentials:'include', body:body.toString()});"
             " const t=await r.text(); try { return {status:r.status, json:JSON.parse(t)}; } catch(e){ return {status:r.status, text:t.slice(0,400)}; }"
             " } catch(e){ return {_err:String(e)}; } }")


def jar():
    d = json.loads(SECRETS.read_text()).get("instagram", {})
    return {k: v for k, v in d.items() if isinstance(v, str)}


def main():
    from playwright.sync_api import sync_playwright
    ig = jar()
    with ExperimentRun("ig_recover", "A_ANCHOR", KEY, auth_mode="session") as run:
        if "sessionid" not in ig:
            run.unavailable("ig", "no_sessionid"); return
        with sync_playwright() as p:
            try: b = p.chromium.launch(headless=True, channel="chromium", args=["--no-sandbox", "--disable-gpu"])
            except Exception: b = p.chromium.launch(headless=True, args=["--no-sandbox", "--disable-gpu"])
            ctx = b.new_context(user_agent=UA, locale="en-US")
            ctx.add_cookies([{"name": k, "value": v, "domain": ".instagram.com", "path": "/", "secure": True, "sameSite": "None"} for k, v in ig.items()])
            page = ctx.new_page()
            page.goto("https://www.instagram.com/", wait_until="domcontentloaded", timeout=45000)
            page.wait_for_timeout(3000)
            res = page.evaluate(LOOKUP_JS, HANDLE)
            ctx.close(); b.close()
        j = (res or {}).get("json", {}) if isinstance(res, dict) else {}
        masked = {k: j.get(k) for k in ("obfuscated_email", "obfuscated_phone_number", "has_valid_phone",
                                        "can_email_reset", "can_sms_reset", "can_wa_reset", "email_sent") if k in j}
        if j.get("obfuscated_email"):
            run.fact("ig_masked_email", j["obfuscated_email"], tier=REPORTED, source_url=f"https://instagram.com/{HANDLE}", signals=["identity_declared"])
        if j.get("obfuscated_phone_number"):
            run.fact("ig_masked_phone", j["obfuscated_phone_number"], tier=REPORTED, source_url=f"https://instagram.com/{HANDLE}", signals=["identity_declared"])
        run.fact("ig_recover_options", json.dumps(masked), tier=REPORTED)
        print("STATUS:", res.get("status") if isinstance(res, dict) else res)
        print("MASKED CONTACT:", json.dumps(masked, indent=2) if masked else "(none returned)")
        if not masked and isinstance(res, dict):
            print("raw:", json.dumps(res)[:400])
        print("RUN_DIR:", run.dir)


if __name__ == "__main__":
    main()
