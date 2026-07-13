#!/usr/bin/env python3
"""x_browser.py — authenticated X/Twitter read (operator's session) of @example_user.

His tweets were 402-walled logged-out. With the operator's X cookies injected into Chromium we render
his profile + timeline and extract the RICH interaction signal X carries: replies (responded_to),
mentions, reposts, quotes — the real 'actual connections'. Prefers the intercepted GraphQL JSON
(clean structured tweets) and falls back to the rendered DOM. KEEP-ALL, badge honestly; screenshot=proof.
"""
import json, re, pathlib, os, time
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

ROOT = pathlib.Path(__file__).resolve().parent
SECRETS = ROOT / ".secrets" / "cookies.json"
UA = ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) "
      "Chrome/125.0.0.0 Safari/537.36")
HANDLE = os.environ.get("OSINT_HANDLE", "example_user")


def jar_for(plat):
    raw = json.loads(SECRETS.read_text()).get(plat, {})
    return {k: v for k, v in raw.items() if isinstance(v, str)} if isinstance(raw, dict) else {}


def pw_cookies(jar, domain):
    return [{"name": k, "value": v, "domain": domain, "path": "/", "secure": True, "sameSite": "None"} for k, v in jar.items()]


def _safe_json(resp):
    try:
        if "json" in resp.headers.get("content-type", ""):
            return resp.json()
    except Exception:
        return None
    return None


def walk_tweets(obj, out):
    if isinstance(obj, dict):
        if isinstance(obj.get("full_text"), str) and "entities" in obj:
            out.append(obj)
        for v in obj.values():
            walk_tweets(v, out)
    elif isinstance(obj, list):
        for it in obj:
            walk_tweets(it, out)


def walk_users(obj, out):
    if isinstance(obj, dict):
        if "screen_name" in obj and "followers_count" in obj:
            out.append(obj)
        for v in obj.values():
            walk_users(v, out)
    elif isinstance(obj, list):
        for it in obj:
            walk_users(it, out)


def main():
    from playwright.sync_api import sync_playwright
    jar = jar_for("twitter")
    with ExperimentRun("x_authenticated", "C_BEHAVIORAL", "subject", auth_mode="session") as run:
        run.fact("cookie_names:twitter", ",".join(sorted(jar)), tier=INFERRED)
        if "auth_token" not in jar:
            run.unavailable("x", "no_auth_token"); return
        with sync_playwright() as p:
            _args = ["--disable-blink-features=AutomationControlled", "--no-sandbox"]
            try:
                b = p.chromium.launch(headless=True, channel="chromium", args=_args)
            except Exception:
                b = p.chromium.launch(headless=True, args=_args)
            ctx = b.new_context(user_agent=UA, viewport={"width": 1440, "height": 1000}, locale="en-US")
            ctx.add_init_script("Object.defineProperty(navigator,'webdriver',{get:()=>undefined})")
            for dom in (".x.com", ".twitter.com"):
                ctx.add_cookies(pw_cookies(jar, dom))
            page = ctx.new_page()
            captured = []
            page.on("response", lambda r: (lambda j: captured.append(j) if j else None)(_safe_json(r))
                    if ("graphql" in r.url or "UserBy" in r.url or "UserTweets" in r.url) else None)
            with run.span("x_profile"):
                try:
                    page.goto(f"https://x.com/{HANDLE}", wait_until="domcontentloaded", timeout=45000)
                    page.wait_for_timeout(6000)
                    for _ in range(4):
                        page.mouse.wheel(0, 3000); page.wait_for_timeout(2500)
                except Exception as e:
                    run.unavailable(f"x:{HANDLE}", f"nav_error:{type(e).__name__}")
                try: page.screenshot(path=str(run.dir / "artifacts" / "x_profile.png"), full_page=False)
                except Exception: pass
                run.event("artifact", data={"name": "x_profile.png"})
                if "/login" in page.url or "i/flow/login" in page.url or "/account/access" in page.url:
                    run.unavailable(f"x:{HANDLE}", f"session_invalid_or_challenge:{page.url[:70]}"); ctx.close(); b.close(); return

                # ---- structured profile from intercepted GraphQL ----
                users = []
                for j in captured:
                    walk_users(j, users)
                me = None
                for u in users:
                    if u.get("screen_name", "").lower() == HANDLE.lower():
                        me = u; break
                src = f"https://x.com/{HANDLE}"
                if me:
                    sigs = ["name_match"] if "subject" in (me.get("name", "").lower()) else []
                    url_in_bio = ((me.get("entities", {}) or {}).get("url", {}) or {}).get("urls", [])
                    if any("tenra" in (x.get("expanded_url", "") or "").lower() for x in url_in_bio) or "tenra" in (me.get("description", "").lower()):
                        sigs.append("bio_match")
                    tier = VERIFIED if len(set(sigs)) >= 2 else REPORTED
                    run.account("twitter", src, handle=HANDLE, tier=tier, corroboration=sigs or ["name_match"], source_category="social")
                    for f, v in (("x_name", me.get("name")), ("x_bio", me.get("description")),
                                 ("x_followers", me.get("followers_count")), ("x_following", me.get("friends_count")),
                                 ("x_tweets_count", me.get("statuses_count")), ("x_location", me.get("location")),
                                 ("x_created", me.get("created_at")), ("x_verified", me.get("verified") or me.get("is_blue_verified"))):
                        if v not in (None, ""):
                            run.fact(f, v, source_url=src, tier=REPORTED)
                    for x in url_in_bio:
                        if x.get("expanded_url"):
                            run.fact("x_bio_link", x["expanded_url"], source_url=src, tier=REPORTED)
                else:
                    run.fact("x_profile_json", "not_captured (DOM-only)", tier=INFERRED)

                # ---- tweets: prefer structured JSON, mine replies/mentions/reposts ----
                tweets, seen = [], set()
                for j in captured:
                    walk_tweets(j, tweets)
                edge_ct = 0
                for t in tweets:
                    tid = t.get("id_str") or t.get("full_text", "")[:40]
                    if tid in seen:
                        continue
                    seen.add(tid)
                    txt = t.get("full_text", "")
                    ent = t.get("entities", {}) or {}
                    rep = t.get("in_reply_to_screen_name")
                    if rep and rep.lower() != HANDLE.lower():
                        run.edge(rep, "responded_to", evidence=f"@{HANDLE} replied to @{rep}: {txt[:60]}", signals=["reply"], tier=REPORTED); edge_ct += 1
                    for um in ent.get("user_mentions", []) or []:
                        sn = um.get("screen_name")
                        if sn and sn.lower() != HANDLE.lower():
                            run.edge(sn, "mentions", evidence=f"@{HANDLE} mentioned @{sn}: {txt[:50]}", signals=["mention"], tier=REPORTED); edge_ct += 1
                    if t.get("retweeted_status_result") or txt.startswith("RT @"):
                        m = re.match(r"RT @(\w+)", txt)
                        if m:
                            run.edge(m.group(1), "reposted", evidence=f"@{HANDLE} reposted @{m.group(1)}", signals=["repost"], tier=REPORTED); edge_ct += 1
                    run.fact("x_tweet", txt[:200], source_url=src, tier=REPORTED)
                run.fact("x_tweets_extracted", len(seen), tier=REPORTED)
                run.fact("x_interaction_edges", edge_ct, tier=REPORTED)

                # ---- DOM fallback if JSON gave nothing ----
                if not tweets:
                    try:
                        for art in page.query_selector_all("article[data-testid='tweet']")[:25]:
                            whole = art.inner_text()
                            tn = art.query_selector("[data-testid='tweetText']")
                            ttext = tn.inner_text() if tn else ""
                            rm = re.search(r"Replying to\s+((?:@\w+\s*)+)", whole)
                            if rm:
                                for u in re.findall(r"@(\w+)", rm.group(1)):
                                    if u.lower() != HANDLE.lower():
                                        run.edge(u, "responded_to", evidence=f"@{HANDLE} replied to @{u} (DOM)", signals=["reply"], tier=REPORTED)
                            for u in re.findall(r"@(\w+)", ttext):
                                if u.lower() != HANDLE.lower():
                                    run.edge(u, "mentions", evidence=f"@{HANDLE} tweet mentions @{u} (DOM)", signals=["mention"], tier=REPORTED)
                            if ttext:
                                run.fact("x_tweet_dom", ttext[:200], source_url=src, tier=REPORTED)
                    except Exception:
                        pass
            ctx.close(); b.close()
        print(json.dumps({"run_id": run.run_id, **run.metrics()}, indent=2))
        print("RUN_DIR:", run.dir)


if __name__ == "__main__":
    main()
