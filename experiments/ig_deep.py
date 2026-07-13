#!/usr/bin/env python3
"""ig_deep.py — DEEP authenticated Instagram acquisition (operator session, one confirmed handle).

The cold-start scan missed subject because no anchor existed. Given a CONFIRMED public handle, this
goes deep: renders the profile in a real browser with the operator's IG session, captures every
Instagram JSON response (web_profile_info + GraphQL pagination + embedded script JSON), SCROLLS to load
all posts (bounded, stop-reason logged — never silent truncation), and the /tagged/ tab, then extracts:
  • profile: full_name, bio (+entities), external_url/bio_links, follower/following/post counts,
    is_private/verified/business, category, pronouns, avatar (→ face pass)
  • per-post: caption, date, location, tagged users, mentions, hashtags, likes, comments, alt-text
  • interaction EDGES: she-tags / she-mentions (outgoing) + tagged-by (incoming, from /tagged tab)
Keep-all + corroboration gate. Strict timestamps: obs.py stamps every record; a human run.log adds
`[ISO-8601Z] msg`. Env: IG_HANDLE, SUBJECT_KEY, IG_MAX_SCROLLS.
"""
import json, re, os, time, pathlib, hashlib
from collections import Counter
from datetime import datetime, timezone
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

ROOT = pathlib.Path(__file__).resolve().parent
SECRETS = ROOT / ".secrets" / "cookies.json"
UA = ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) "
      "Chrome/125.0.0.0 Safari/537.36")
HANDLE = os.environ.get("IG_HANDLE", "example_user")
KEY = os.environ.get("SUBJECT_KEY", "subject")
MAX_SCROLLS = int(os.environ.get("IG_MAX_SCROLLS", "45"))
FACES = pathlib.Path(f"/tmp/{KEY}_faces"); FACES.mkdir(parents=True, exist_ok=True)


def tsz(): return datetime.now(timezone.utc).isoformat()


class Log:
    def __init__(self, run): self.run = run; self.f = open(run.dir / "run.log", "a")
    def __call__(self, m):
        line = f"[{tsz()}] {m}"; print(line); self.f.write(line + "\n"); self.f.flush(); self.run.event("log", data={"msg": m})


def jar():
    d = json.loads(SECRETS.read_text()).get("instagram", {})
    return {k: v for k, v in d.items() if isinstance(v, str)}


def pw_cookies(j):
    return [{"name": k, "value": v, "domain": ".instagram.com", "path": "/", "secure": True, "sameSite": "None"} for k, v in j.items()]


def safe_json(resp):
    try:
        if "json" in resp.headers.get("content-type", ""):
            return resp.json()
    except Exception:
        return None
    return None


def find_users(obj, handle, out):
    if isinstance(obj, dict):
        if obj.get("username") == handle and any(k in obj for k in ("edge_followed_by", "biography", "follower_count", "edge_owner_to_timeline_media")):
            out.append(obj)
        for v in obj.values():
            find_users(v, handle, out)
    elif isinstance(obj, list):
        for it in obj:
            find_users(it, handle, out)


def find_media(obj, out, seen):
    if isinstance(obj, dict):
        sc = obj.get("shortcode") or obj.get("code")
        if sc and any(k in obj for k in ("edge_media_to_caption", "caption", "taken_at_timestamp", "taken_at")):
            if sc not in seen:
                seen.add(sc); out.append(obj)
        for v in obj.values():
            find_media(v, out, seen)
    elif isinstance(obj, list):
        for it in obj:
            find_media(it, out, seen)


def caption_of(n):
    c = n.get("caption")
    if isinstance(c, dict) and c.get("text"): return c["text"]
    if isinstance(c, str): return c
    for e in (n.get("edge_media_to_caption", {}) or {}).get("edges", []):
        t = ((e or {}).get("node") or {}).get("text")
        if t: return t
    return ""


def tagged_of(n):
    out = set()
    for e in (n.get("edge_media_to_tagged_user", {}) or {}).get("edges", []):
        u = ((e.get("node") or {}).get("user") or {}).get("username")
        if u: out.add(u)
    ut = n.get("usertags")
    if isinstance(ut, dict):
        for t in ut.get("in", []) or []:
            u = ((t or {}).get("user") or {}).get("username")
            if u: out.add(u)
    return out


def loc_of(n):
    l = n.get("location")
    return l.get("name") if isinstance(l, dict) and l.get("name") else None


def owner_of(n):
    o = n.get("owner") or n.get("user") or {}
    return o.get("username") if isinstance(o, dict) else None


def date_of(n):
    ts = n.get("taken_at_timestamp") or n.get("taken_at")
    try:
        return datetime.fromtimestamp(int(ts), timezone.utc).date().isoformat() if ts else None
    except Exception:
        return None


def scrape_embedded(page, cap):
    try:
        for m in re.findall(r'<script type="application/json"[^>]*>(\{.*?\})</script>', page.content()):
            try: cap.append(json.loads(m))
            except Exception: pass
    except Exception:
        pass


def scroll_collect(page, cap, media, seen, log, label):
    stalls = 0
    for i in range(MAX_SCROLLS):
        for j in list(cap): find_media(j, media, seen)
        before = len(media)
        try:
            page.evaluate("window.scrollBy(0, document.body.scrollHeight)")
        except Exception:
            try: page.mouse.wheel(0, 8000)
            except Exception: pass
        page.wait_for_timeout(2600)
        for j in list(cap): find_media(j, media, seen)
        after = len(media)
        if i % 3 == 0 or after != before:
            log(f"{label} scroll {i+1}/{MAX_SCROLLS}: media_loaded={after}")
        stalls = stalls + 1 if after == before else 0
        if stalls >= 4:
            log(f"{label}: STOP — no new media after 4 scrolls (loaded {after})"); return "no_new"
    log(f"{label}: STOP — hit scroll cap {MAX_SCROLLS} (loaded {len(media)}; more may exist)"); return "cap"


def record_user(run, log, u):
    src = f"https://instagram.com/{HANDLE}"
    run.account("instagram", src + "/", handle=HANDLE, tier=VERIFIED, corroboration=["id_match", "name_match"], source_category="social")  # operator-confirmed anchor
    fn = u.get("full_name") or ""
    bio = u.get("biography") or ""
    ext = u.get("external_url") or ""
    run.fact("ig_full_name", fn, tier=VERIFIED, source_url=src)
    run.fact("ig_username", u.get("username"), tier=VERIFIED, source_url=src)
    run.fact("ig_bio", bio[:600], tier=REPORTED, source_url=src)
    run.fact("ig_followers", (u.get("edge_followed_by") or {}).get("count"), tier=REPORTED, source_url=src)
    run.fact("ig_following", (u.get("edge_follow") or {}).get("count"), tier=REPORTED, source_url=src)
    run.fact("ig_posts_count", (u.get("edge_owner_to_timeline_media") or {}).get("count"), tier=REPORTED, source_url=src)
    run.fact("ig_is_private", u.get("is_private"), tier=REPORTED, source_url=src)
    run.fact("ig_is_verified", u.get("is_verified"), tier=REPORTED, source_url=src)
    run.fact("ig_id", u.get("id") or u.get("pk"), tier=VERIFIED, source_url=src)
    for f in ("category_name", "business_category_name", "category_enum", "pronouns"):
        if u.get(f): run.fact(f"ig_{f}", u[f], tier=REPORTED, source_url=src)
    if ext:
        run.fact("ig_external_url", ext, tier=VERIFIED, source_url=src, signals=["identity_declared"])
    for bl in (u.get("bio_links") or []):
        if bl.get("url"): run.fact("ig_bio_link", bl["url"], tier=REPORTED, source_url=src, signals=["identity_declared"])
    for ent in ((u.get("biography_with_entities") or {}).get("entities") or []):
        un = ((ent or {}).get("user") or {}).get("username")
        if un: run.edge(un, "mentions", evidence=f"@{un} in {HANDLE} IG bio", signals=["mention"], tier=REPORTED)
    pic = u.get("profile_pic_url_hd") or u.get("profile_pic_url")
    if pic:
        run.fact("ig_avatar_url", pic, tier=REPORTED, source_url=src)
        try:
            import httpx
            (FACES / "ig.jpg").write_bytes(httpx.get(pic, timeout=20).content)
            log(f"avatar downloaded → {FACES/'ig.jpg'}")
        except Exception as e:
            run.unavailable("ig_avatar_download", f"error:{type(e).__name__}")
    log(f"PROFILE: name='{fn}' followers={(u.get('edge_followed_by') or {}).get('count')} following={(u.get('edge_follow') or {}).get('count')} posts={(u.get('edge_owner_to_timeline_media') or {}).get('count')} private={u.get('is_private')} ext={ext}")
    return fn, bio, ext


def main():
    from playwright.sync_api import sync_playwright
    ig = jar()
    with ExperimentRun("ig_deep", "C_BEHAVIORAL", KEY, auth_mode="session") as run:
        log = Log(run)
        log(f"IG DEEP START · handle={HANDLE} · key={KEY} · run_id={run.run_id}")
        if "sessionid" not in ig:
            run.unavailable("ig", "no_sessionid"); return
        cap = []
        with sync_playwright() as p:
            args = ["--no-sandbox", "--disable-gpu", "--no-first-run", "--disable-blink-features=AutomationControlled"]
            try: b = p.chromium.launch(headless=True, channel="chromium", args=args)
            except Exception: b = p.chromium.launch(headless=True, args=args)
            ctx = b.new_context(user_agent=UA, viewport={"width": 1440, "height": 2400}, locale="en-US")
            ctx.add_init_script("Object.defineProperty(navigator,'webdriver',{get:()=>undefined})")
            ctx.add_cookies(pw_cookies(ig))
            page = ctx.new_page()
            page.on("response", lambda r: (lambda j: cap.append(j) if j else None)(safe_json(r)) if "instagram.com" in r.url else None)

            with run.span("ig_profile"):
                try:
                    page.goto(f"https://www.instagram.com/{HANDLE}/", wait_until="domcontentloaded", timeout=45000)
                    page.wait_for_timeout(6500)
                except Exception as e:
                    run.unavailable(f"ig:{HANDLE}", f"nav_error:{type(e).__name__}"); return
                try: page.screenshot(path=str(run.dir / "artifacts" / "ig_profile.png"), full_page=False)
                except Exception: pass
                run.event("artifact", data={"name": "ig_profile.png"})
                if "/accounts/login" in page.url:
                    run.unavailable(f"ig:{HANDLE}", "session_invalid_login_redirect"); return
                scrape_embedded(page, cap)
                # force-fetch the profile object from the page's OWN logged-in session (reliable user object)
                try:
                    wpi = page.evaluate(
                        "async (h) => { try { const r = await fetch('/api/v1/users/web_profile_info/?username='+encodeURIComponent(h),"
                        " {headers:{'x-ig-app-id':'936619743392459'}, credentials:'include'});"
                        " return r.ok ? await r.json() : {_status:r.status}; } catch(e){ return {_err:String(e)}; } }", HANDLE)
                    if isinstance(wpi, dict):
                        cap.append(wpi)
                        log(f"web_profile_info fetched via page-session: {'OK' if wpi.get('data') else wpi}")
                except Exception as e:
                    run.event("wpi_warn", data={"err": repr(e)[:100]}, level="warn")

            users = []
            for j in list(cap): find_users(j, HANDLE, users)
            user = users[0] if users else None

            media, seen = [], set()
            with run.span("ig_scroll_own"):
                scroll_collect(page, cap, media, seen, log, "own-grid")
            scrape_embedded(page, cap)
            if not user:
                users = []
                for j in list(cap): find_users(j, HANDLE, users)
                user = users[0] if users else None

            # /tagged/ tab (posts others tagged her in → incoming ties)
            tagged_media, tseen = [], set()
            with run.span("ig_tagged_tab"):
                try:
                    page.goto(f"https://www.instagram.com/{HANDLE}/tagged/", wait_until="domcontentloaded", timeout=45000)
                    page.wait_for_timeout(5000)
                    scroll_collect(page, cap, tagged_media, tseen, log, "tagged-tab")
                except Exception as e:
                    run.unavailable(f"ig_tagged:{HANDLE}", f"error:{type(e).__name__}")
            ctx.close(); b.close()

        # ── record ──
        if user:
            fn, bio, ext = record_user(run, log, user)
        else:
            run.unavailable(f"ig_user:{HANDLE}", "user_object_not_captured (session/shape)"); fn = bio = ext = ""

        for m in bio and re.findall(r"@([A-Za-z0-9._]{2,30})", bio) or []:
            run.edge(m, "mentions", evidence=f"@{m} in bio", signals=["mention"], tier=REPORTED)

        with run.span("ig_extract_posts"):
            tag_freq, mention_freq, locs, tags_all, dates = Counter(), Counter(), Counter(), set(), []
            for n in media:
                sc = n.get("shortcode") or n.get("code"); cap_txt = caption_of(n); d = date_of(n); loc = loc_of(n)
                tg = tagged_of(n); mn = set(re.findall(r"@([A-Za-z0-9._]{2,30})", cap_txt)) - {HANDLE}
                hs = set(re.findall(r"#(\w{2,40})", cap_txt))
                if d: dates.append(d)
                if loc: locs[loc] += 1
                for h in hs: tags_all.add(h.lower())
                for u in tg:
                    if u != HANDLE:
                        tag_freq[u] += 1
                        run.edge(u, "tagged", evidence=f"{HANDLE} tagged @{u} in post {sc} ({d})", signals=["tag"], tier=REPORTED)
                for u in mn:
                    mention_freq[u] += 1
                    run.edge(u, "mentions", evidence=f"{HANDLE} mentioned @{u} in {sc}", signals=["mention"], tier=REPORTED)
                run.fact(f"ig_post:{sc}", f"{d} | loc={loc} | tags={sorted(tg)} | {cap_txt[:120]}", tier=REPORTED, source_url=f"https://instagram.com/p/{sc}/")
            # incoming: /tagged tab owners
            tagged_by = Counter()
            for n in tagged_media:
                ow = owner_of(n)
                if ow and ow != HANDLE:
                    tagged_by[ow] += 1
                    run.edge(ow, "tagged_by", evidence=f"@{ow} tagged {HANDLE} in their post {n.get('shortcode')}", signals=["tag"], tier=REPORTED)
            run.fact("ig_posts_loaded", len(media), tier=REPORTED)
            run.fact("ig_tagged_tab_loaded", len(tagged_media), tier=REPORTED)
            run.fact("ig_date_range", f"{min(dates) if dates else '?'} .. {max(dates) if dates else '?'}", tier=REPORTED)
            run.fact("ig_top_tagged (her closest ties)", json.dumps(tag_freq.most_common(15)), tier=REPORTED)
            run.fact("ig_top_mentioned", json.dumps(mention_freq.most_common(10)), tier=REPORTED)
            run.fact("ig_tagged_by (incoming)", json.dumps(tagged_by.most_common(10)), tier=REPORTED)
            run.fact("ig_locations", json.dumps(locs.most_common(20)), tier=REPORTED)
            run.fact("ig_hashtags", ",".join(sorted(tags_all)[:40]), tier=REPORTED)
            log(f"POSTS: own={len(media)} tagged-tab={len(tagged_media)} | tags:{len(tag_freq)} mentions:{len(mention_freq)} taggedby:{len(tagged_by)} locs:{len(locs)} | dates {min(dates) if dates else '?'}..{max(dates) if dates else '?'}")

        # external_url fetch (pivot to her site/linktree)
        if ext:
            with run.span("ig_external_url"):
                try:
                    import httpx
                    r = httpx.get(ext, timeout=20, follow_redirects=True, headers={"User-Agent": UA})
                    links = list(dict.fromkeys(re.findall(r'https?://[^\s"\'<>]+', r.text)))[:30]
                    run.fact("ig_external_url_status", f"{r.status_code} final={str(r.url)[:60]}", tier=REPORTED, source_url=ext)
                    run.fact("ig_external_url_links", ",".join(l for l in links if not any(x in l for x in ("w3.org", "schema.org")))[:600], tier=REPORTED, source_url=ext)
                    log(f"external_url {ext} → {r.status_code}, {len(links)} links")
                except Exception as e:
                    run.unavailable("ig_external_url", f"error:{type(e).__name__}")

        m = run.metrics()
        log(f"IG DEEP DONE · accts={m['accounts_total']} facts={m['facts']} edges={m['interaction_edges']} blocks={m['blocks']} wall={m['wall_time_s']}s")
        print(json.dumps({"run_id": run.run_id, "posts": len(media), "tagged_tab": len(tagged_media), **m}, indent=2))
        print("RUN_DIR:", run.dir)


if __name__ == "__main__":
    main()
