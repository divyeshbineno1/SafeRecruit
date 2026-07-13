#!/usr/bin/env python3
"""ig_deep2.py — MAXIMUM-depth IG extraction on a confirmed handle (operator session).

Goes past the metadata graph: enumerates FOLLOWING + FOLLOWERS (the real network → school/family/firm),
pulls HIGHLIGHT titles (name life events), FULL captions (no truncation), and DOWNLOADS every post image
(full-res) for vision/OCR. Specifically flags any follow/follower matching the firm cluster or the
subject's surname (family/alts). Bounded + stop-reasons logged; strict ISO-8601 timestamps + run.log.
Env: IG_HANDLE, SUBJECT_KEY, FOLLOW_PAGES (default 10 → ~500 each).
"""
import json, re, os, time, pathlib
from collections import Counter
from datetime import datetime, timezone
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

ROOT = pathlib.Path(__file__).resolve().parent
SECRETS = ROOT / ".secrets" / "cookies.json"
UA = ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Safari/537.36")
HANDLE = os.environ.get("IG_HANDLE", "example_user")
KEY = os.environ.get("SUBJECT_KEY", "subject")
FOLLOW_PAGES = int(os.environ.get("FOLLOW_PAGES", "10"))
MEDIA_DIR = pathlib.Path(f"/tmp/{KEY}_media"); MEDIA_DIR.mkdir(parents=True, exist_ok=True)
FIRM = ["operator", "bine", "subject", "dinesh", "tenra", "yastavalu", "azure-resource"]
SURNAME = os.environ.get("SUBJECT_SURNAME", "example")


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
        if sc and any(k in obj for k in ("edge_media_to_caption", "caption", "taken_at_timestamp", "taken_at", "display_url")):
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


def img_of(n):
    return n.get("display_url") or n.get("thumbnail_src") or ((n.get("image_versions2", {}) or {}).get("candidates", [{}])[0] or {}).get("url")


FRIEND_JS = """async ({id, path, max_id}) => {
  try {
    const csrf = (document.cookie.match(/csrftoken=([^;]+)/)||[])[1] || '';
    const u = `/api/v1/friendships/${id}/${path}/?count=50` + (max_id ? `&max_id=${encodeURIComponent(max_id)}` : '');
    const r = await fetch(u, {headers:{'x-ig-app-id':'936619743392459','x-csrftoken':csrf}, credentials:'include'});
    return r.ok ? await r.json() : {_status:r.status};
  } catch(e){ return {_err:String(e)}; }
}"""

HL_JS = """async (id) => {
  try {
    const csrf = (document.cookie.match(/csrftoken=([^;]+)/)||[])[1] || '';
    const r = await fetch(`/api/v1/highlights/${id}/highlights_tray/`, {headers:{'x-ig-app-id':'936619743392459','x-csrftoken':csrf}, credentials:'include'});
    return r.ok ? await r.json() : {_status:r.status};
  } catch(e){ return {_err:String(e)}; }
}"""

WPI_JS = """async (h) => {
  try { const r = await fetch('/api/v1/users/web_profile_info/?username='+encodeURIComponent(h), {headers:{'x-ig-app-id':'936619743392459'}, credentials:'include'});
        return r.ok ? await r.json() : {_status:r.status}; } catch(e){ return {_err:String(e)}; }
}"""


def enum_friends(page, uid, path, log, pages):
    out, max_id = [], ""
    for i in range(pages):
        data = page.evaluate(FRIEND_JS, {"id": uid, "path": path, "max_id": max_id})
        if not isinstance(data, dict) or "users" not in data:
            log(f"{path}: STOP page {i+1} — {data if isinstance(data, dict) else 'bad'}"); break
        for u in data["users"]:
            out.append((u.get("username"), (u.get("full_name") or "")))
        max_id = data.get("next_max_id")
        if i % 2 == 0 or not max_id:
            log(f"{path} page {i+1}: total={len(out)}")
        if not max_id:
            log(f"{path}: COMPLETE ({len(out)})"); break
        page.wait_for_timeout(2200)
    else:
        log(f"{path}: STOP — page cap {pages} (total {len(out)}; more may exist)")
    return out


def main():
    from playwright.sync_api import sync_playwright
    ig = jar()
    with ExperimentRun("ig_deep2", "C_BEHAVIORAL", KEY, auth_mode="session") as run:
        log = Log(run); log(f"IG DEEP2 START · handle={HANDLE} · run_id={run.run_id}")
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
            try:
                page.goto(f"https://www.instagram.com/{HANDLE}/", wait_until="domcontentloaded", timeout=45000)
                page.wait_for_timeout(6000)
            except Exception as e:
                run.unavailable(f"ig:{HANDLE}", f"nav_error:{type(e).__name__}"); return
            if "/accounts/login" in page.url:
                run.unavailable(f"ig:{HANDLE}", "session_invalid"); return
            # profile via page session
            wpi = page.evaluate(WPI_JS, HANDLE)
            if isinstance(wpi, dict): cap.append(wpi)
            users = []
            for j in list(cap): find_users(j, HANDLE, users)
            user = users[0] if users else None
            uid = (user or {}).get("id") or (user or {}).get("pk")
            if not uid:
                run.unavailable("ig_uid", "no_user_id (session/shape)"); ctx.close(); b.close()
            else:
                fn = (user.get("full_name") or "")
                run.account("instagram", f"https://instagram.com/{HANDLE}/", handle=HANDLE, tier=VERIFIED, corroboration=["id_match", "name_match"], source_category="social")
                run.fact("ig_full_name", fn, tier=VERIFIED)
                log(f"uid={uid} full_name='{fn}'")
                # FOLLOWING + FOLLOWERS
                with run.span("following"):
                    following = enum_friends(page, uid, "following", log, FOLLOW_PAGES)
                with run.span("followers"):
                    followers = enum_friends(page, uid, "followers", log, FOLLOW_PAGES)
                # HIGHLIGHTS
                with run.span("highlights"):
                    hl = page.evaluate(HL_JS, uid)
                    titles = []
                    if isinstance(hl, dict):
                        for t in hl.get("tray", []) or []:
                            ttl = t.get("node", {}).get("title") if "node" in t else t.get("title")
                            if ttl: titles.append(ttl)
                    run.fact("ig_highlight_titles", json.dumps(titles), tier=REPORTED)
                    log(f"highlights: {titles}")
                # timeline media (for full captions + image download)
                with run.span("timeline"):
                    media, seen = [], set()
                    for k in range(30):
                        for j in list(cap): find_media(j, media, seen)
                        before = len(media)
                        try: page.evaluate("window.scrollBy(0, document.body.scrollHeight)")
                        except Exception: pass
                        page.wait_for_timeout(2400)
                        for j in list(cap): find_media(j, media, seen)
                        if len(media) == before and k > 3: break
                    log(f"timeline: {len(media)} media nodes")
                ctx.close(); b.close()

                # ── analysis ──
                # flag firm-cluster + family/alts in the network
                net = [(u, f, "following") for u, f in following] + [(u, f, "followers") for u, f in followers]
                for u, f, rel in net:
                    low = f"{u} {f}".lower()
                    if any(t in low for t in FIRM):
                        run.fact(f"FIRM_TIE:{rel}:{u}", f, tier=REPORTED, signals=["geo_match"])
                        log(f"*** FIRM TIE ({rel}): @{u} '{f}'")
                    if SURNAME in low and u != HANDLE:
                        run.fact(f"family_or_alt:{rel}:{u}", f, tier=INFERRED)
                run.fact("ig_following_count_enumerated", len(following), tier=REPORTED)
                run.fact("ig_followers_count_enumerated", len(followers), tier=REPORTED)
                # who she follows that looks like colleges/orgs (heuristic)
                orgs = [(u, f) for u, f in following if any(w in f"{u} {f}".lower() for w in ("college", "university", "institute", "school", ".edu", "official", "hyderabad", "studios", "films", "productions", "casting", "agency"))]
                run.fact("ig_following_orgs (edu/agency/film)", json.dumps(orgs[:40]), tier=REPORTED)
                # full captions + image download
                with run.span("media_download"):
                    caps_dump = []
                    for i, n in enumerate(media[:45]):
                        sc = n.get("shortcode") or n.get("code"); c = caption_of(n); u = img_of(n)
                        if c: caps_dump.append(f"[{sc}] {c}")
                        if u:
                            try:
                                import httpx
                                (MEDIA_DIR / f"{i:02d}_{sc}.jpg").write_bytes(httpx.get(u, timeout=25, headers={"User-Agent": UA}).content)
                            except Exception:
                                pass
                    (run.dir / "artifacts" / "captions.txt").write_text("\n\n".join(caps_dump))
                    run.event("artifact", data={"name": "captions.txt"})
                    log(f"downloaded {len(list(MEDIA_DIR.glob('*.jpg')))} images → {MEDIA_DIR}; {len(caps_dump)} full captions saved")
                # dump network for review
                (run.dir / "artifacts" / "following.txt").write_text("\n".join(f"{u}\t{f}" for u, f in following))
                (run.dir / "artifacts" / "followers.txt").write_text("\n".join(f"{u}\t{f}" for u, f in followers))
        m = run.metrics()
        log(f"IG DEEP2 DONE · following={len(following) if uid else 0} followers={len(followers) if uid else 0} facts={m['facts']} wall={m['wall_time_s']}s")
        print(json.dumps({"run_id": run.run_id, "uid": uid, "following": len(following) if uid else 0, "followers": len(followers) if uid else 0, "images": len(list(MEDIA_DIR.glob('*.jpg'))), **m}, indent=2))
        print("RUN_DIR:", run.dir)


if __name__ == "__main__":
    main()
