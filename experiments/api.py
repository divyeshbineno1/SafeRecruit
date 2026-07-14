#!/usr/bin/env python3
"""api.py — the Deep-Scan HTTP API (champion pipeline behind one call).

Implements docs/api-interface-spec.md over the engine where the champion features actually live:
the scan.py $0 tiers + obs.py keep-all/corroboration harness + the authenticated IG deep read +
a geo/entity-INFERENCE stage (the "Jumeirah Golf Estates -> Dubai" corroboration, made reproducible)
+ a PARSED narrative summary. Zero new deps (stdlib http.server + httpx/playwright already present).

  POST /deep-scan            {subject, config, sessions[]}  -> 202 {scan_id, run_dir, accepted/skipped tiers}
  GET  /deep-scan/{id}       -> {status, phase, metrics, (profile+summary when done)}
  GET  /deep-scan/{id}/events-> the timestamped run.log (text)
  GET  /deep-scan/{id}/profile -> profile.json + parsed summary (markdown + struct)
  GET  /sessions/schema      -> per-platform required cookies (paste-form contract)
  POST /verify               {subject}  -> consent-seed cross-verify (holehe/gravatar/phone), no session
  GET  /healthz              -> {ok, egress_ip, sessions_available[]}

Session tokens: pasted per request in sessions[] (or fall back to .secrets/cookies.json for the
operator's own consented session). Names-only logging; values never printed. Run:  ./venv/bin/python api.py
"""
import json, os, re, time, threading, hashlib, hmac, pathlib, socket, ipaddress
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, urljoin

import scan                                   # reuse the champion $0 tiers verbatim
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED, BOUNDARY, STRONG_SINGLE, WEAK_ONLY
from ig_deep2 import (pw_cookies, safe_json, find_users, find_media, caption_of, img_of,
                      enum_friends, FRIEND_JS, HL_JS, WPI_JS)   # reuse the authenticated-IG helpers verbatim

ROOT = pathlib.Path(__file__).resolve().parent
SECRETS = ROOT / ".secrets" / "cookies.json"
UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Safari/537.36"
PORT = int(os.environ.get("API_PORT", "8099"))
# A12: optional bearer token. When set, /deep-scan + /verify + scan-status reads require
# `Authorization: Bearer <API_TOKEN>`. Empty (dev default) => auth disabled (main() warns once).
API_TOKEN = os.environ.get("API_TOKEN", "").strip()
MAX_BODY = 4 * 1024 * 1024   # 4MB cap on POST bodies — reject oversized Content-Length before reading (DoS guard)
GH_HDR = {"User-Agent": UA, "Accept": "application/vnd.github+json"}
if os.environ.get("GITHUB_TOKEN"):                        # optional: raises the 60/hr anon limit to 5000/hr
    GH_HDR["Authorization"] = f"Bearer {os.environ['GITHUB_TOKEN']}"


def _gh_json(r):
    try: return r.json() if r and getattr(r, "status_code", 0) == 200 else None
    except Exception: return None


# Metadata / internal hostnames that must never be fetched even before DNS resolution.
_SSRF_DENY_HOSTS = {"169.254.169.254", "metadata.google.internal", "metadata"}


def _ssrf_safe(url):
    """Audit A11 SSRF guard for URLs discovered in search/crawl results (NOT the engine's own
    hardcoded platform navigations). Returns True only when it is safe to fetch/render `url`:
      • scheme is http/https (rejects file:/gopher:/ftp:/data:/…);
      • the hostname is not a known metadata/internal name; and
      • EVERY IP the hostname resolves to is public — reject if any resolved address is
        private / loopback / link-local / reserved / multicast / unspecified, or the cloud
        metadata IP 169.254.169.254. Any resolution/parse failure → False (fail closed).
      Checking the RESOLVED IPs (not just the literal host) closes the STATIC private-DNS case;
      full DNS-rebinding (a re-resolving fetch getting a different answer) is only partly mitigated
      by re-validating `page.url` after each navigation + per-redirect-hop in `_extract_content`."""
    try:
        p = urlparse(url)
    except Exception:
        return False
    if p.scheme not in ("http", "https"):
        return False
    host = (p.hostname or "").strip().rstrip(".")
    if not host or host.lower() in _SSRF_DENY_HOSTS:
        return False
    try:
        port = p.port or (443 if p.scheme == "https" else 80)
        infos = socket.getaddrinfo(host, port, proto=socket.IPPROTO_TCP)
    except Exception:
        return False
    if not infos:
        return False
    for info in infos:
        try:
            addr = ipaddress.ip_address(info[4][0])
        except ValueError:
            return False
        if (addr.is_private or addr.is_loopback or addr.is_link_local or addr.is_reserved
                or addr.is_multicast or addr.is_unspecified or str(addr) == "169.254.169.254"):
            return False
    return True


AZ_ENDPOINT = os.environ.get("AZURE_OPENAI_ENDPOINT", "https://your-azure-resource.cognitiveservices.azure.com/").rstrip("/")
AZ_CHAT_MODEL = os.environ.get("AZURE_CHAT_DEPLOYMENT", "gpt-5-mini")   # fast extraction model


def _az_token():
    import subprocess
    try:
        return subprocess.run(["az", "account", "get-access-token", "--resource", "https://cognitiveservices.azure.com",
                               "--query", "accessToken", "-o", "tsv"], capture_output=True, text=True, timeout=30).stdout.strip()
    except Exception:
        return ""

# ── session contract (mirrors docs/api-interface-spec.md §3-4) ───────────────────────────────
REQUIRED = {"instagram": ["sessionid"], "threads": ["sessionid"], "linkedin": ["li_at", "JSESSIONID"],
            "x": ["auth_token", "ct0"], "twitter": ["auth_token", "ct0"], "facebook": ["c_user", "xs"],
            "reddit": ["reddit_session"]}
INJECT_FORBIDDEN = {"linkedin"}   # li_at inject into a fresh browser rotates it -> logout; cdp_attach only
SESSIONS_SCHEMA = {p: {"required": c, "inject_forbidden": p in INJECT_FORBIDDEN} for p, c in REQUIRED.items()}

# ── the geo/entity gazetteer — the "smart inference" layer (extensible) ───────────────────────
# (regex, kind, canonical_value). A hit contributes ONE signal, typed by which tier the text came from
# (geo_match for observed location/caption, bio_match for a stated bio/company/commit field). Two
# INDEPENDENT source-types agreeing => >=2 signals => VERIFIED, exactly like the corroboration gate.
GAZETTEER = [
    (r"jumeirah|burj khalifa|dubai marina|palm jumeirah|\bdifc\b|\bdubai\b|\buae\b|emirates golf", "location", "Dubai, UAE"),
    (r"beaver stadium|happy valley|nittany|state college|university park|penn ?state|\bpsu\b", "education", "Penn State University"),
    (r"hi-?tec[h]? city|gachibowli|banjara hills|jubilee hills|\bhyderabad\b|telangana|hitec city", "location", "Hyderabad, India"),
    (r"\bmumbai\b|bandra|andheri|powai", "location", "Mumbai, India"),
    (r"\bbengaluru\b|\bbangalore\b|koramangala|indiranagar|whitefield", "location", "Bengaluru, India"),
    (r"marina bay|sentosa|\bsingapore\b|orchard road", "location", "Singapore"),
    (r"\bkpmg\b", "employer", "KPMG"),
    (r"\bmicrosoft\b|responsible ai", "employer", "Microsoft"),
    (r"\bgoogle\b|alphabet|deepmind", "employer", "Google"),
    (r"\bamazon\b|\baws\b", "employer", "Amazon"),
    (r"\bdeloitte\b", "employer", "Deloitte"),
    (r"\bey\b|ernst.?young|pwc|accenture", "employer", "Big-4/Consulting"),
    (r"tenra|yastavalu|azure-resource", "employer", "Tenra Intelligence"),
    (r"\biit\b|indian institute of technology", "education", "IIT"),
    (r"\bnit\b|national institute of technology", "education", "NIT"),
    (r"bits ?pilani", "education", "BITS Pilani"),
    (r"kmit|keshav memorial", "education", "KMIT (Keshav Memorial)"),
    (r"osmania university", "education", "Osmania University"),
    (r"@rorymcilroy|golfdigest|@pgatour|jumeirah golf|\bgolf\b", "interest", "Golf"),
    (r"juice ?wrld", "interest", "Music: Juice WRLD"),
]
GENERIC = [(r"\U0001F4CD\s*([A-Za-z][A-Za-z ,]{2,28})", "location"),          # 📍 pin emoji
           (r"\bbased in ([A-Z][a-zA-Z ,]{2,28})", "location"),
           (r"\blives in ([A-Z][a-zA-Z ,]{2,28})", "location")]

JOBS, JOBS_LOCK = {}, threading.Lock()


def _job_set(job, **kw):
    """Mutate a per-job dict under JOBS_LOCK (the background pipeline thread races _job_view's snapshot copy)."""
    with JOBS_LOCK:
        job.update(kw)


def tsz(): return datetime.now(timezone.utc).isoformat()


def _slug(s): return re.sub(r"[^a-z0-9]+", "-", (s or "").lower()).strip("-") or "node"


def _source_signal(src):
    """Type the corroboration signal by the tier the text came from (honest independence)."""
    s = src.lower()
    if s.startswith(("ig", "caption", "location", "highlight", "timeline")): return "geo_match"
    if "gravatar" in s or "declared" in s or "linktree" in s: return "identity_declared"
    if s.startswith(("github", "gitmine", "commit")) or any(k in s for k in ("bio", "company", "employer", "location_fact")):
        return "bio_match"
    return "name_match"   # weak (search snippet / niche) — never verifies alone


# ── authenticated Instagram deep tier (adapted from ig_deep2 — champion behavioral layer) ─────
def _pw_cookies(jar, domain):
    return [{"name": k, "value": v, "domain": domain, "path": "/", "secure": True, "sameSite": "None"}
            for k, v in jar.items() if isinstance(v, str)]


def _walk(obj, pred, acc, cap_n=500):
    if len(acc) >= cap_n: return
    if isinstance(obj, dict):
        if pred(obj): acc.append(obj)
        for v in obj.values(): _walk(v, pred, acc, cap_n)
    elif isinstance(obj, list):
        for it in obj: _walk(it, pred, acc, cap_n)


def _ig_enum(page, uid, path, pages, log, run=None, cache_id=None, config=None):
    """Enumerate following/followers → FULL user objects (username·full_name·pk·is_verified), with a
    RATE GOVERNOR (human pacing + jitter, back-off+retry on throttle) and RESUME (a persistent per-subject
    cache so each paced pass continues where the last stopped → a big account fills across several runs).
    Returns (users, complete_bool)."""
    import random
    cfg = config or {}
    pace, jitter = float(cfg.get("net_pace", 3.5)), float(cfg.get("net_jitter", 2.5))
    cache_f = None
    if cache_id:
        (ROOT / ".network_cache").mkdir(exist_ok=True)
        cache_f = ROOT / ".network_cache" / f"{re.sub(r'[^A-Za-z0-9_]', '_', cache_id)}.json"
    out, max_id, seen = [], "", set()
    if cache_f and cache_f.exists():                                 # RESUME a prior paced pass
        try:
            c = json.loads(cache_f.read_text())
            out = c.get("users", []); max_id = c.get("cursor") or ""
            seen = {u.get("username") for u in out}
            if c.get("complete"):
                log(f"{path}: RESUME — already complete ({len(out)} cached)"); return out, True
            log(f"{path}: RESUME from cursor (have {len(out)} cached)")
        except Exception:
            pass
    complete = False
    for i in range(pages):
        data, tries = None, 0
        while tries <= 2:                                            # back-off + retry on throttle/empty
            try: data = page.evaluate(FRIEND_JS, {"id": uid, "path": path, "max_id": max_id})
            except Exception: data = None
            if isinstance(data, dict) and "users" in data:
                break
            tries += 1; wait = 20 if tries == 1 else 45
            log(f"{path}: throttled/empty (page {i + 1}, try {tries}) — back off {wait}s: {str(data)[:70]}")
            if run: run.event("net_throttle", data={"path": path, "page": i + 1})
            page.wait_for_timeout(wait * 1000)
        if not (isinstance(data, dict) and "users" in data):
            if run: run.unavailable(f"ig_enum:{path}", f"blocked_at_page_{i + 1} (cursor saved — re-run to RESUME)")
            break
        for u in data["users"]:
            un = u.get("username")
            if un and un not in seen:
                seen.add(un); out.append({"username": un, "full_name": u.get("full_name") or "",
                                          "pk": str(u.get("pk") or u.get("id") or ""), "is_verified": bool(u.get("is_verified")),
                                          "is_private": bool(u.get("is_private"))})
        max_id = data.get("next_max_id") or ""
        if cache_f:                                                  # persist after EVERY page (resume-safe)
            try: cache_f.write_text(json.dumps({"cursor": max_id, "users": out, "complete": not max_id, "path": path}))
            except Exception: pass
        if not max_id:
            complete = True; log(f"{path}: COMPLETE ({len(out)})"); break
        if i % 3 == 0: log(f"{path}: {len(out)} enumerated…")
        page.wait_for_timeout(int((pace + random.random() * jitter) * 1000))   # human-paced + jitter
    else:
        log(f"{path}: page cap {pages} hit ({len(out)}; more exist — re-run to RESUME)")
    return out, complete


def _ig_network(page, run, subj, log, following, followers, caps, config, fing_total=None, folr_total=None):
    """MUTUAL-graph intelligence: follow∩followback strong ties, ranked (surname→family, co-tag→interacts);
    co-mention community clustering; bounded per-mutual profile reads → network-derived inference (an
    employer/location shared across ≥2 mutuals is a cluster signal); optional follow-triangulation. Bounded,
    human-paced, block-aware. Returns the ranked mutuals for the associate frontier."""
    ig_handle = ((subj.get("handles") or {}).get("instagram") or "").lower()
    by_user = {}
    for u in following + followers:
        by_user.setdefault(u["username"], u)
    fset = {u["username"] for u in following}
    rset = {u["username"] for u in followers}
    mutual_names = sorted(fset & rset)
    fing_full = (fing_total is None) or (len(fset) >= fing_total)
    folr_full = (folr_total is None) or (len(rset) >= folr_total)
    cov = (f"following {len(fset)}/{fing_total if fing_total is not None else '?'}{'' if fing_full else ' (PARTIAL)'} · "
           f"followers {len(rset)}/{folr_total if folr_total is not None else '?'}{'' if folr_full else ' (SAMPLE)'}")
    run.fact("ig_mutual_count",
             f"{len(mutual_names)} mutuals (follow∩followback) — enumerated {cov}"
             + ("" if folr_full else " · NOTE: follower list SAMPLED → mutual count is a LOWER BOUND (mutuals beyond the sample are missed; config.full_network for exact)"),
             tier=REPORTED, signals=["mutual_follow"])
    if not folr_full:                           # absence ≠ clean: never let a sampled follower list read as the full mutual set
        run.unavailable("mutual_coverage", f"followers {len(rset)}/{folr_total} sampled — mutual set is a LOWER BOUND (config.full_network=exact)")
    if not mutual_names:
        log(f"network: 0 mutuals in the enumerated sample ({cov})"); return {"mutuals": [], "mutual_count": 0}
    # co-mention graph from the subject's own captions (who is tagged together)
    co = {}
    for c in caps:
        tags = {t for t in re.findall(r"@([A-Za-z0-9._]{2,30})", c) if t.lower() != ig_handle}
        for a in tags:
            co.setdefault(a, set()).update(tags - {a})
    surname = subj["name"].split()[-1].lower() if len(subj["name"].split()) > 1 else ""

    def score(name):
        u = by_user.get(name, {}); fn = (u.get("full_name") or "").lower(); s = 0
        if surname and len(surname) > 2 and surname in fn: s += 4           # shared surname → family
        if name in co: s += 2 + min(len(co[name]), 3)                       # co-tagged → real interaction
        if not u.get("is_verified"): s += 1                                 # a real person, not a celeb the subject follows
        if u.get("full_name"): s += 1
        return s

    ranked = sorted(mutual_names, key=score, reverse=True)
    fam = []
    for name in ranked[:40]:
        u = by_user.get(name, {}); fn = u.get("full_name") or ""
        is_fam = bool(surname and len(surname) > 2 and surname in fn.lower())
        if is_fam: fam.append(f"{name} ({fn})")
        sigs = ["mutual_follow"] + (["name_match"] if is_fam else []) + (["mention"] if name in co else [])
        run.fact(f"ig_mutual:{name}", f"{fn}{' · shares surname → family?' if is_fam else ''}{' · co-tagged' if name in co else ''}".strip(),
                 tier=REPORTED, signals=sigs, source_url=f"https://instagram.com/{name}/")
    if fam:
        run.fact("network_family_candidates", ", ".join(fam[:10]), tier=REPORTED, signals=["mutual_follow", "name_match"])
    # community: connected components over the co-mention graph
    seen_cl, clusters = set(), []
    for start in co:
        if start in seen_cl:
            continue
        stack, comp = [start], set()
        while stack:
            n = stack.pop()
            if n in seen_cl:
                continue
            seen_cl.add(n); comp.add(n); stack.extend(co.get(n, set()) - seen_cl)
        if len(comp) >= 3:
            clusters.append(comp)
    for i, cl in enumerate(sorted(clusters, key=len, reverse=True)[:5]):
        run.fact(f"ig_community_cluster:{i + 1}", f"{len(cl)} co-tagged: {sorted(cl)[:12]}", tier=INFERRED, signals=["mention"])
    # ── bounded per-mutual profile reads → mini-identity + shared employer/location inference ──
    topk = int((config or {}).get("network_reads", 8))
    emp, loc, reads = {}, {}, 0
    for name in ranked[:topk]:
        try:
            prof = page.evaluate(WPI_JS, name); page.wait_for_timeout(2600)   # human pacing
        except Exception:
            continue
        u = None
        if isinstance(prof, dict):
            uu = []; find_users(prof, name, uu)
            u = uu[0] if uu else ((prof.get("data") or {}).get("user"))
        if not isinstance(u, dict):
            run.unavailable(f"mutual_read:{name}", "no_profile (rate-limit/private/challenge)"); continue
        reads += 1
        fn2, bio2, ext2 = u.get("full_name") or "", u.get("biography") or "", u.get("external_url") or ""
        run.fact(f"mutual_profile:{name}", f"{fn2} · {bio2[:100]} · {ext2}".strip(" ·"), tier=REPORTED,
                 source_url=f"https://instagram.com/{name}/", signals=["mutual_follow"])
        if ext2:
            run.account("declared_link", ext2, tier=INFERRED, corroboration=["identity_declared"], source_category="network")
        low = f"{bio2} {ext2}".lower()
        for pat, kind, val in GAZETTEER:
            if re.search(pat, low):
                (emp if kind == "employer" else loc if kind == "location" else {}).setdefault(val, []).append(name)
    for val, who in emp.items():
        if len(who) >= 2:
            run.fact(f"network_shared_employer:{val}", f"{len(who)} of the subject's mutuals link to {val}: {who[:6]}",
                     tier=REPORTED, signals=["bio_match", "mutual_follow"])
    for val, who in loc.items():
        if len(who) >= 2:
            run.fact(f"network_shared_location:{val}", f"{len(who)} mutuals at {val}: {who[:6]}", tier=REPORTED, signals=["geo_match", "mutual_follow"])
    # ── optional follow-triangulation: does each top mutual also follow the subject's OTHER mutuals? ──
    if (config or {}).get("triangulate"):
        tri = {}
        for name in ranked[:int((config or {}).get("triangulate_reads", 6))]:
            pk = by_user.get(name, {}).get("pk")
            if not pk:
                continue
            try:
                data = page.evaluate(FRIEND_JS, {"id": pk, "path": "following", "max_id": ""}); page.wait_for_timeout(2600)
            except Exception:
                continue
            if not isinstance(data, dict) or "users" not in data:
                run.unavailable(f"triangulate:{name}", "no_data (private/rate-limit)"); continue
            overlap = {x.get("username") for x in data["users"]} & set(mutual_names)
            if overlap:
                tri[name] = sorted(overlap)
                run.fact(f"network_triangulation:{name}", f"{name} also follows {len(overlap)} of the subject's mutuals: {sorted(overlap)[:8]}",
                         tier=REPORTED, signals=["mutual_follow"])
        if tri:
            center = max(tri, key=lambda k: len(tri[k]))
            run.fact("network_community_center", f"{center} is the most cross-connected mutual ({len(tri[center])} shared ties) → hub of the subject's real community",
                     tier=REPORTED, signals=["mutual_follow"])
    log(f"network: {len(mutual_names)} mutuals · {len(clusters)} co-mention clusters · {reads}/{topk} profiles read · "
        f"{len(fam)} family-surname · shared-employers={list(emp)}")
    return {"mutuals": [{"u": n, "fn": by_user.get(n, {}).get("full_name", "")} for n in ranked[:24]],
            "mutual_count": len(mutual_names), "clusters": len(clusters), "family": fam}


def tier_ig_auth(run, subj, log, ig_cookies, handle=None, config=None):
    handle = handle or (subj.get("handles", {}) or {}).get("instagram")
    if not handle:                              # NEVER guess a first-name account — that misattributes a stranger
        run.unavailable("instagram", "no_confirmed_handle (won't guess a first-name account)"); return {}
    pages = int((config or {}).get("ig_pages", 3)); scroll = int((config or {}).get("ig_scroll", 8))
    if "sessionid" not in ig_cookies:
        run.unavailable(f"instagram:{handle}", "no_sessionid"); return {}
    try:
        from playwright.sync_api import sync_playwright
    except Exception as e:
        run.unavailable("instagram", f"playwright_missing:{type(e).__name__}"); return {}
    cap, out = [], {"handle": handle}
    try:
        with sync_playwright() as p:
            args = ["--no-sandbox", "--disable-gpu", "--no-first-run", "--disable-blink-features=AutomationControlled"]
            try: b = p.chromium.launch(headless=True, channel="chromium", args=args)
            except Exception: b = p.chromium.launch(headless=True, args=args)
            ctx = b.new_context(user_agent=UA, viewport={"width": 1440, "height": 2400}, locale="en-US")
            ctx.add_init_script("Object.defineProperty(navigator,'webdriver',{get:()=>undefined})")
            ctx.add_cookies(pw_cookies(ig_cookies))
            page = ctx.new_page()
            page.on("response", lambda r: (lambda j: cap.append(j) if j else None)(safe_json(r)) if "instagram.com" in r.url else None)
            page.goto(f"https://www.instagram.com/{handle}/", wait_until="domcontentloaded", timeout=45000)
            page.wait_for_timeout(6000)
            if "/accounts/login" in page.url:
                run.unavailable(f"instagram:{handle}", "session_invalid"); ctx.close(); b.close(); return out
            _b = _page_blocked(page)                          # audit A8: a 429/challenge ≠ an empty profile
            if _b:
                run.unavailable(f"instagram:{handle}", f"blocked:{_b}"); ctx.close(); b.close(); return out
            wpi = page.evaluate(WPI_JS, handle)
            if isinstance(wpi, dict): cap.append(wpi)
            users = []
            for j in list(cap): find_users(j, handle, users)
            user = users[0] if users else None
            uid = (user or {}).get("id") or (user or {}).get("pk")
            if not uid:
                run.unavailable("instagram_uid", "no_user_id (session/shape)"); ctx.close(); b.close(); return out
            fn = user.get("full_name") or ""
            bio = user.get("biography") or ""
            # NAME-CHECK before VERIFIED: reading a profile at a handle does NOT prove it's the subject.
            _parts = [p.lower() for p in subj["name"].split() if len(p) > 2]
            _name_ok = bool(fn) and any(p in fn.lower() for p in _parts)
            run.account("instagram", f"https://instagram.com/{handle}/", handle=handle,
                        tier=VERIFIED if _name_ok else REPORTED,
                        corroboration=["id_match", "name_match"] if _name_ok else ["name_match"], source_category="social")
            if not _name_ok:
                run.decision(f"instagram:{handle}", "name_mismatch",
                             f"IG profile name '{fn}' does not match subject '{subj['name']}' — kept REPORTED, not VERIFIED")
            run.fact("ig_full_name", fn, tier=REPORTED, signals=["id_match"] if _name_ok else [])
            if bio: run.fact("ig_bio", bio, tier=REPORTED)
            for ext in (user.get("external_url"), ((user.get("bio_links") or [{}])[0] or {}).get("url")):
                if ext: run.account("declared_link", ext, tier=REPORTED, corroboration=["identity_declared"], source_category="identity")
            log(f"ig: uid={uid} name='{fn}' followers={user.get('edge_followed_by',{}).get('count') or user.get('follower_count')}")
            # following is small → enumerate it FULLY; followers can be huge → deep sample (or full_network=exact).
            # Rate-governed + RESUMABLE: each paced pass continues from the persistent cache (a big account fills
            # across several runs). Re-run the same subject to resume where a throttle stopped it.
            fing_pages = int((config or {}).get("following_pages", max(pages, 40)))
            folr_pages = 500 if (config or {}).get("full_network") else int((config or {}).get("follower_pages", max(pages, 20)))
            ckey = f"{subj['key']}_{uid}"
            with run.span("ig_following"):
                following, _fc = _ig_enum(page, uid, "following", fing_pages, log, run, f"{ckey}_following", config)
            with run.span("ig_followers"):
                followers, _lc = _ig_enum(page, uid, "followers", folr_pages, log, run, f"{ckey}_followers", config)
            with run.span("ig_highlights"):
                hl = page.evaluate(HL_JS, uid); titles = []
                if isinstance(hl, dict):
                    for t in hl.get("tray", []) or []:
                        ttl = (t.get("node", {}) or {}).get("title") if "node" in t else t.get("title")
                        if ttl: titles.append(ttl)
                if titles: run.fact("ig_highlight_titles", ", ".join(titles), tier=REPORTED)
            with run.span("ig_timeline"):
                media, seen = [], set()
                for k in range(scroll):
                    for j in list(cap): find_media(j, media, seen)
                    before = len(media)
                    try: page.evaluate("window.scrollBy(0, document.body.scrollHeight)")
                    except Exception: pass
                    page.wait_for_timeout(2200)
                    for j in list(cap): find_media(j, media, seen)
                    if len(media) == before and k > 3: break
            caps = [f"[{n.get('shortcode') or n.get('code')}] {caption_of(n)}" for n in media[:45] if caption_of(n)]
            (run.dir / "artifacts" / "captions.txt").write_text("\n\n".join(caps))
            if caps: run.fact("ig_captions", " || ".join(caps)[:6000], tier=REPORTED)   # fed to the inference stage
            # interaction edges: @mentions inside her OWN captions are true ties (mention)
            tagged = set(re.findall(r"@([A-Za-z0-9._]{2,30})", " ".join(caps)))
            for t in sorted(tagged)[:40]:
                if t.lower() != handle.lower():
                    run.edge(t, "mentions", evidence=f"@{t} mentioned in {handle}'s own post caption",
                             signals=["mention", "tag"], tier=REPORTED)
            # firm/family scan of the network (kept as facts, never edges)
            for u in following + followers:
                uname, fname = u["username"], u["full_name"]
                low = f"{uname} {fname}".lower()
                if any(x in low for x in ("college", "university", "institute", ".edu", "official", "studios", "films", "agency", "casting")):
                    run.fact(f"ig_following_org:{uname}", fname or uname, tier=REPORTED, signals=["bio_match"])
            (run.dir / "artifacts" / "following.txt").write_text("\n".join(f"{u['username']}\t{u['full_name']}" for u in following))
            (run.dir / "artifacts" / "followers.txt").write_text("\n".join(f"{u['username']}\t{u['full_name']}" for u in followers))
            # MUTUAL-graph network intelligence (real inner circle + community + network-derived inference)
            net = {}
            try:
                with run.span("ig_network"):
                    net = _ig_network(page, run, subj, log, following, followers, caps, config,
                                      fing_total=(user.get("edge_follow", {}) or {}).get("count") or user.get("following_count"),
                                      folr_total=(user.get("edge_followed_by", {}) or {}).get("count") or user.get("follower_count"))
            except Exception as e:
                run.unavailable("ig_network", f"error:{type(e).__name__}:{str(e)[:60]}")
            out.update({"uid": uid, "following": len(following), "followers": len(followers),
                        "captions": len(caps), "mentions_edged": len(tagged),
                        "mutuals": net.get("mutuals", []), "mutual_count": net.get("mutual_count", 0)})
            ctx.close(); b.close()
    except Exception as e:
        run.unavailable(f"instagram:{handle}", f"error:{type(e).__name__}:{str(e)[:80]}")
    return out


# ── web-research tier: headless-Google DORKING + link-follow + doc/page CONTENT extraction ─────
SOCIAL_HOSTS = ("linkedin.com", "instagram.com", "twitter.com", "x.com", "facebook.com", "youtube.com",
                "tiktok.com", "pinterest.com", "reddit.com", "threads.net", "threads.com")
# namesake-dominated directories / people-aggregators / registries — keep their SNIPPET as a fact, but
# never spend extraction budget crawling them (they list many different people of the same name).
DENY_EXTRACT_HOST = ("zaubacorp", "company-information.service.gov.uk", "practo", "lybrate", "eka.care",
                     "scribd", "justdial", "iosweb", "tofler", "instafinancials", "zoominfo", "rocketreach",
                     "signalhire", "leadiq", "mca.gov.in", "sulekha")
DENY_EXTRACT_PATH = ("mgt-7", "mgt7", "annual_return", "annual-return", "annual_report", "form-mgt",
                     "form-no", "/directory", "member-directory", "-directory-")


def _deny_extract(url):
    low = url.lower(); host = re.sub(r"^https?://(www\.)?", "", low).split("/")[0]
    return any(d in host for d in DENY_EXTRACT_HOST) or any(d in low for d in DENY_EXTRACT_PATH)


_NONAME = {"Privacy Policy", "Terms Of", "Our Team", "About Us", "Read More", "Learn More", "Sign Up",
           "Log In", "Get Started", "Case Study", "All Rights", "Cookie Policy", "Book Now", "Contact Us",
           "Home Page", "Follow Us", "Join Us", "Meet The", "The Team", "Our Story", "Get In", "Skip To"}
_NONAME_WORD = ("Policy", "Terms", "Rights", "Cookie", "Privacy", "Reserved", "Copyright", "Careers", "Solutions",
                "Science", "Studies", "Study", "Services", "Strategy", "Deployment", "Audit", "Analytics",
                "Intelligence", "Learning", "Models", "Platform", "Systems", "Digital", "Global", "Ventures",
                "Labs", "Data", "Machine", "Product", "Design", "State", "University", "Business", "Company")


def _person_names(text):
    """Person names from a rendered team/about page: PREFER capitalized First-Last bigrams sitting next to a
    ROLE word (founder/engineer/lead/…) — a real person, not a marketing heading. Fallback = plain bigrams."""
    text = text or ""
    ROLE = r"founder|co-?founder|ceo|cto|coo|cfo|chief|head\b|lead\b|director|engineer|scientist|designer|manager|president|partner|analyst|researcher|advisor|intern|developer|architect"
    NAME = r"[A-Z][a-z]{1,14} [A-Z][a-z]{1,14}"
    out, seen = [], set()

    def add(nm):
        nm = nm.strip()
        if nm in _NONAME or any(w in nm for w in _NONAME_WORD) or nm.lower() in seen:
            return
        seen.add(nm.lower()); out.append(nm)

    for m in re.finditer(rf"({NAME})[\s,\-–—|:·]{{0,6}}(?:{ROLE})", text, re.I):
        add(m.group(1))
    for m in re.finditer(rf"(?:{ROLE})[\s,\-–—|:·]{{0,6}}({NAME})", text, re.I):
        add(m.group(1))
    # team-card structure: a short Title-case name LINE (incl. FIRST-name-only) immediately followed by a
    # role/discipline line — this is how team pages actually list people ("subject\nAI & Data Science\n…").
    lines = [ln.strip() for ln in text.split("\n")]
    for i in range(len(lines) - 1):
        ln = lines[i]
        # each word must be real name-casing (Initial-cap + lowercase) → excludes ALL-CAPS acronyms (KPMG, AI, SOC)
        if re.fullmatch(r"[A-Z][a-z][a-z.'\-]{0,16}( [A-Z][a-z][a-z.'\-]{0,16}){0,2}", ln) and re.search(ROLE, lines[i + 1], re.I):
            add(ln)
    if not out:                                    # fallback: plain First-Last bigrams (noisier)
        for m in re.findall(rf"\b({NAME})\b", text):
            add(m)
    return out


def _serp(page, engine, query, num=25, run=None, pages=1):
    """Local SerpAPI-equivalent: drive headless google.com / bing.com and parse PROPER structured organic
    results — title + link + the real description snippet — like SerpAPI returns. PAGINATES up to `pages`
    (Google `&start=`, Bing `&first=`), stopping early on a page with no NEW results ('exhausted at page N')
    or a CAPTCHA/rate-limit ('blocked at page N' — audit A8: blocked ≠ 'no results'). Honest either way."""
    import urllib.parse
    q = urllib.parse.quote(query)
    _CAPTCHA = ("/sorry/", "unusual traffic", "recaptcha", "verify you are human", "are not a robot",
                "detected unusual", "captcha")
    all_res, seen = [], set()
    for pi in range(max(1, pages)):
        start = pi * 10
        url = {"google": f"https://www.google.com/search?q={q}&num={num}&hl=en&start={start}",
               "bing": f"https://www.bing.com/search?q={q}&count={num}&first={pi * 10 + 1}"}[engine]
        try:
            page.goto(url, wait_until="domcontentloaded", timeout=30000); page.wait_for_timeout(2400)
        except Exception:
            if run: run.unavailable(f"serp:{engine}", f"nav_error_p{pi + 1}")
            break
        try: _pgtxt = (page.content()[:6000] or "").lower()
        except Exception: _pgtxt = ""
        out = []
        if engine == "google":
            for a in page.query_selector_all("a:has(h3)"):        # organic result = <a> wrapping an <h3>
                href = a.get_attribute("href") or ""
                if not href.startswith("http") or "google.com" in href or "/aclk" in href or "/url?" in href:
                    continue
                h3 = a.query_selector("h3"); title = (h3.inner_text() if h3 else "").strip()
                snippet = ""
                try:                                               # the actual description element in the same result
                    snippet = a.evaluate("""el => {
                        const c = el.closest('div.g') || el.closest('div[data-hveid]') || el.closest('div[jscontroller]') || el.parentElement;
                        if(!c) return '';
                        const s = c.querySelector('div[data-sncf], .VwiC3b, div[role=\"text\"], span.aCOpRe, div[style*=\"line-clamp\"]');
                        return s ? s.innerText : '';
                    }""") or ""
                except Exception:
                    pass
                out.append({"url": href.split("#")[0], "title": title[:160], "snippet": snippet.strip()[:340]})
        else:
            for li in page.query_selector_all("li.b_algo"):
                a = li.query_selector("h2 a")
                if not a: continue
                href = a.get_attribute("href") or ""
                if not href.startswith("http"): continue
                cap = li.query_selector(".b_caption p") or li.query_selector(".b_caption")
                out.append({"url": href.split("#")[0], "title": a.inner_text().strip()[:160],
                            "snippet": (cap.inner_text() if cap else "").strip()[:340]})
        pagenew = 0
        for r in out:                                             # dedupe within THIS query across pages
            u = r["url"].split("?")[0].rstrip("/")
            if u in seen: continue
            seen.add(u); r["url"] = u; all_res.append(r); pagenew += 1
        if not out and any(m in _pgtxt for m in _CAPTCHA):
            if run: run.unavailable(f"serp:{engine}", f"blocked_or_captcha_p{pi + 1} (rate-limited — NOT 'no results found')")
            break
        if pagenew == 0:                                          # exhausted — no new organic results on this page
            if run and pi > 0: run.event("serp_exhausted", data={"engine": engine, "query": query[:60], "pages": pi + 1})
            break
        if pages > 1: page.wait_for_timeout(1700)                 # pace between pages (throttle-avoidance)
    return all_res


_DDG_UA = ("Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 "
           "(KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1")


def _ddg_lite_parse(txt, num, out, seen):
    """Parse one DDG-lite result page into out[] (dedup via seen). Returns count of NEW results this page."""
    import urllib.parse, html as _h
    rows = re.findall(r"""<a\b[^>]*href="([^"]+)"[^>]*class=['"]result-link['"][^>]*>(.*?)</a>""", txt, re.S)
    snips = [_h.unescape(re.sub("<[^>]+>", "", s)).strip()
             for s in re.findall(r"""class=['"]result-snippet['"][^>]*>(.*?)</td>""", txt, re.S)]
    new = 0
    for i, (href, tinner) in enumerate(rows[:num]):
        mu = re.search(r"uddg=([^&]+)", href)
        real = urllib.parse.unquote(mu.group(1)) if mu else href
        if not real.startswith("http"):
            continue
        real = real.split("#")[0].rstrip("/")
        if real in seen:
            continue
        seen.add(real)
        title = _h.unescape(re.sub("<[^>]+>", "", tinner)).strip()
        out.append({"url": real, "title": title[:160], "snippet": (snips[i] if i < len(snips) else "")[:340]})
        new += 1
    return new


def _ddg_next_form(txt):
    """Extract the DDG-lite 'Next Page' form's hidden inputs → the POST body for the following page (or None)."""
    import html as _h
    for f in re.findall(r"<form[^>]*>(.*?)</form>", txt, re.S):
        fields = dict(re.findall(r'<input[^>]*\bname="([^"]+)"[^>]*\bvalue="([^"]*)"', f))
        if fields.get("s"):                                       # 's' offset present → a real pagination form
            return {k: _h.unescape(v) for k, v in fields.items()}
    return None


def _ddg_lite(run, query, num=25, pages=1):
    """Anonymous DuckDuckGo-LITE SERP — no login, no browser, $0. Surfaces social-profile URLs (especially
    Instagram) that headless Google/Bing organic parsing misses (live-proven: it returns the CORRECT
    `instagram.com/<handle>` where google/bing surfaced only a same-name namesake). PAGINATES up to `pages`
    by following the site's own 'Next Page' form (hidden q/s/dc/vqd fields). Honest `unavailable` on a
    202/429 anti-bot throttle (absence ≠ 'no results'); stops early when a page yields no new results."""
    import urllib.parse
    hdr = {"User-Agent": _DDG_UA, "Accept-Language": "en-US"}
    out, seen, next_fields = [], set(), None
    for pi in range(max(1, pages)):
        try:
            if pi == 0:
                r = run.http("get", "https://lite.duckduckgo.com/lite/?q=" + urllib.parse.quote(query), headers=hdr)
            else:
                if not next_fields:
                    break
                # dummy ?p= keeps the cassette key unique per page (body carries the real offset); DDG ignores it
                r = run.http("post", f"https://lite.duckduckgo.com/lite/?p={pi}", headers={**hdr,
                             "Content-Type": "application/x-www-form-urlencoded"}, data=next_fields)
        except Exception:
            r = None
        if not r or r.status_code != 200:
            run.unavailable("serp:ddg_lite", f"blocked_{getattr(r, 'status_code', 'err')}_p{pi + 1} (throttled — NOT 'no results')")
            break
        got = _ddg_lite_parse(r.text, num, out, seen)
        next_fields = _ddg_next_form(r.text)
        if got == 0 and pi > 0:                                   # exhausted
            break
        if pages > 1 and pi + 1 < pages:
            time.sleep(3.5)                                       # pace between pages (DDG 202-throttles rapid queries)
    return out


def tier_structured_apis(run, subj, log, config=None):
    """STRUCTURED, $0, NO-AUTH source layer — mechanistically INDEPENDENT of the SERP-scraping tiers (a hit here
    corroborates a scraped one) and free of the CAPTCHA/namesake-ranking fragility of scraped SERPs. Fires the
    sources relevant to the subject, KEEP-ALL + gated (name-only never verifies):
      • Bluesky (auth-free social graph)   • HN Algolia (tech footprint)   • Wikidata (notable-person entity + disambig)
      • OpenAlex (academic author → institution + CO-AUTHOR associate edges)   • Wayback (historical/deleted snapshots)."""
    import urllib.parse
    name = subj["name"]; full = name.lower()
    hints = [h.lower() for h in ((subj.get("hints", {}).get("firm") or []) + (subj.get("hints", {}).get("geo") or []))]
    skip = set(x.lower() for x in (config or {}).get("skip", []))
    n = 0

    def _json(r):
        try: return r.json() if r and r.status_code == 200 else None
        except Exception: return None

    if "bluesky" not in skip:                                  # Bluesky — auth-free actor search
        try:
            with run.span("bluesky"):
                r = run.http("get", "https://public.api.bsky.app/xrpc/app.bsky.actor.searchActors?limit=8&q=" + urllib.parse.quote(name),
                             headers={"User-Agent": UA})
                for a in (_json(r) or {}).get("actors", [])[:8]:
                    dn = (a.get("displayName") or "").strip()
                    if dn and dn.lower() == full:              # display-name equals the subject's full name
                        bio = a.get("description") or ""
                        sigs = ["name_match"] + (["bio_match"] if any(h in bio.lower() for h in hints) else [])
                        run.account("bluesky", f"https://bsky.app/profile/{a['handle']}", handle=a["handle"],
                                    tier=REPORTED, corroboration=sigs, source_category="social")
                        if bio: run.fact(f"bsky_bio:{a['handle']}", bio[:300], tier=REPORTED, signals=["name_match"])
                        n += 1
        except Exception as e:
            run.unavailable("bluesky", f"error:{type(e).__name__}")

    if "hn" not in skip:                                       # Hacker News (tech footprint) via Algolia
        try:
            with run.span("hn"):
                r = run.http("get", "https://hn.algolia.com/api/v1/search?hitsPerPage=5&query=" + urllib.parse.quote(f'"{name}"'))
                for h in (_json(r) or {}).get("hits", [])[:5]:
                    txt = re.sub("<[^>]+>", "", h.get("comment_text") or h.get("story_text") or h.get("title") or "")
                    if name.lower() in txt.lower():
                        run.fact(f"hn:{h.get('objectID')}", f"{h.get('author', '?')}: {txt[:200]}", tier=INFERRED,
                                 signals=["name_match"], source_url=f"https://news.ycombinator.com/item?id={h.get('objectID')}")
                        n += 1
        except Exception as e:
            run.unavailable("hn", f"error:{type(e).__name__}")

    if "wikidata" not in skip:                                 # Wikidata entity (notable-person disambiguation)
        try:
            with run.span("wikidata"):
                r = run.http("get", "https://www.wikidata.org/w/api.php?action=wbsearchentities&language=en&format=json&limit=5&search=" +
                             urllib.parse.quote(name))
                for e in (_json(r) or {}).get("search", [])[:5]:
                    desc = e.get("description") or ""
                    hinted = any(h in desc.lower() for h in hints)
                    run.fact(f"wikidata:{e.get('id')}", f"{e.get('label')} — {desc}", source_url=e.get("concepturi"),
                             tier=REPORTED if hinted else BOUNDARY, signals=["bio_match"] if hinted else ["name_match"])
                    n += 1
        except Exception as e:
            run.unavailable("wikidata", f"error:{type(e).__name__}")

    if "openalex" not in skip:                                 # OpenAlex academic author → institution + CO-AUTHORS
        try:
            with run.span("openalex"):
                r = run.http("get", "https://api.openalex.org/authors?per-page=5&search=" + urllib.parse.quote(name))
                authors = (_json(r) or {}).get("results", [])

                def _inst(au): return ((au.get("last_known_institutions") or [{}])[0] or {}).get("display_name") or ""
                def _hinted(au): return bool(hints) and any(h in _inst(au).lower() for h in hints)
                authors = sorted(authors, key=lambda au: (0 if _hinted(au) else 1, -(au.get("works_count") or 0)))
                for au in authors[:4]:
                    wc = au.get("works_count") or 0; hinted = _hinted(au)
                    run.fact(f"openalex:{(au.get('id') or '').split('/')[-1]}", f"{au.get('display_name')} · {_inst(au)} · {wc} works",
                             source_url=au.get("id"), tier=REPORTED if hinted else INFERRED,   # institution match earns it; name-alone stays INFERRED
                             signals=["bio_match"] if hinted else ["name_match"])
                    n += 1
                # co-author associate edges ONLY from the BEST-matched author (hint-corroborated if a hint exists),
                # deduped — a namesake's co-authors are the wrong associates, so we don't graft the whole result set.
                best = authors[0] if authors and (_hinted(authors[0]) or not hints) else None
                if best:
                    aid = (best.get("id") or "").split("/")[-1]; seen_co = set()
                    wr = run.http("get", f"https://api.openalex.org/works?per-page=5&filter=author.id:{aid}")
                    for w in (_json(wr) or {}).get("results", [])[:5]:
                        for aa in (w.get("authorships") or []):
                            co = ((aa.get("author") or {}).get("display_name") or "").strip()
                            if co and co.lower() != full and co.lower() not in seen_co:
                                seen_co.add(co.lower())
                                run.edge(co, "co_author", evidence=f"co-authored '{(w.get('title') or '')[:80]}' w/ {best.get('display_name')} (OpenAlex)",
                                         signals=["co_authorship"], tier=REPORTED)
                                n += 1
        except Exception as e:
            run.unavailable("openalex", f"error:{type(e).__name__}")

    if "wayback" not in skip:                                  # Wayback — historical/deleted snapshots of found URLs
        try:
            with run.span("wayback"):
                urls = list(dict.fromkeys(a.get("url") for a in run.accounts if (a.get("url") or "").startswith("http")))[:6]
                for u in urls:
                    key = u.split("//", 1)[-1]
                    r = run.http("get", "http://web.archive.org/cdx/search/cdx?output=json&limit=3&collapse=timestamp:6&url=" + urllib.parse.quote(key))
                    rows = _json(r) or []
                    if len(rows) > 1:
                        oldest = rows[1][1][:8]
                        run.fact(f"wayback:{key[:50]}", f"{len(rows) - 1} archived snapshot(s); oldest {oldest} (account age / deleted-content re-read)",
                                 tier=INFERRED, signals=["name_match"], source_url=f"https://web.archive.org/web/{oldest}/{u}")
                        n += 1
        except Exception as e:
            run.unavailable("wayback", f"error:{type(e).__name__}")

    log(f"structured_apis: {n} facts/edges/accounts from bluesky·hn·wikidata·openalex·wayback")
    return {"n": n}


def _page_blocked(page):
    """Audit A8 — 'absence ≠ clean': detect a 429 / CAPTCHA / login-wall / challenge page so a rate-limited or
    walled read is recorded as BLOCKED (unavailable), never as a genuinely empty profile. Checks the current
    page URL + a slice of the rendered HTML (case-insensitive) for block markers. Returns the matched marker
    (a short reason string) or None. The content read is guarded — a torn-down page must not raise."""
    # URL-level signals: the URL itself IS a wall/challenge (unambiguous).
    url_mark = ("/sorry/", "/authwall", "checkpoint/challenge", "/challenge", "recaptcha")
    # Content markers specific to bot/challenge pages — safe to match anywhere in the HTML. NOTE: "recaptcha" is
    # deliberately NOT here — a reCAPTCHA WIDGET (api.js / g-recaptcha) is embedded on countless legitimate
    # team/about/careers/contact pages, so matching it in HTML would drop exactly the content we mine.
    strong_mark = ("detected unusual traffic", "verify you are human", "are not a robot",
                   "enter the characters you see", "cf-challenge", "just a moment...")
    # Ambiguous markers — a real article can legitimately contain these. Only treat as BLOCKED when the page has
    # almost no VISIBLE text (a wall/error/challenge page is tiny; a genuine content page is long). Bare "429" is
    # dropped entirely — far too generic (matches prices/ids). This avoids false "blocked" on real content.
    weak_mark = ("unusual traffic", "rate limit", "too many requests", "temporarily blocked", "sign in to continue",
                 "please log in", "captcha", "please wait a few minutes", "try again later")
    try: url = (page.url or "").lower()
    except Exception: url = ""
    for m in url_mark:
        if m in url:
            return m
    try: html = (page.content() or "")
    except Exception: html = ""
    low = html.lower()
    for m in strong_mark:
        if m in low:
            return m
    try: vis = page.inner_text("body")
    except Exception: vis = html
    if len(vis) < 1200:                                   # wall/challenge/error page — little visible text
        for m in weak_mark:
            if m in low:
                return m
    return None


def _render_extract(page, run, url):
    """Render a page IN THE BROWSER so JavaScript executes (a Next.js/React team page actually populates),
    then take the visible text. This is what a bare HTTP fetch (trafilatura on raw HTML) misses. PDFs → pypdf."""
    if not _ssrf_safe(url):                                    # A11: never render a discovered internal/private URL
        run.unavailable(f"web_fetch:{url[:60]}", "blocked_ssrf_internal_address"); return ""
    if url.lower().endswith((".pdf", ".doc", ".docx")):
        return _extract_content(run, url)
    try:
        page.goto(url, wait_until="domcontentloaded", timeout=25000)
        if not _ssrf_safe(page.url):                          # A11: the browser may have followed a 30x to an internal host
            run.unavailable(f"web_fetch:{url[:60]}", "blocked_ssrf_redirect_to_internal"); return ""
        _b = _page_blocked(page)                              # audit A8: a 429/CAPTCHA/wall is NOT empty content
        if _b:
            run.unavailable(f"web_fetch:{url[:60]}", f"blocked:{_b}"); return ""
        page.wait_for_timeout(3000)                           # let JS render (team lists, etc.)
        try: page.mouse.wheel(0, 2200); page.wait_for_timeout(900)
        except Exception: pass
        run.event("web_render", data={"url": url})
        try:
            txt = page.inner_text("body")                     # the rendered, visible text (what a human sees)
        except Exception:
            txt = ""
        if len(txt) < 60:
            try:
                import trafilatura
                txt = trafilatura.extract(page.content(), favor_recall=True) or ""
            except Exception:
                pass
        return (txt or "")[:9000]
    except Exception:
        return ""


def _render_deep(page, run, url, scrolls=14):
    """Deep render for a single-page-app: scroll to the bottom until the page height stops growing (forces
    lazy/intersection-mounted sections to render), AND click nav buttons like 'Team'/'About' (which on an SPA
    are onClick scroll-to-section, not <a href>) so those sections mount. Then return the full visible text."""
    if not _ssrf_safe(url):                                    # A11: never deep-render a discovered internal/private URL
        run.unavailable(f"web_fetch:{url[:60]}", "blocked_ssrf_internal_address"); return ""
    try:
        page.goto(url, wait_until="domcontentloaded", timeout=25000)
        if not _ssrf_safe(page.url):                          # A11: browser may have followed a 30x to an internal host
            run.unavailable(f"web_fetch:{url[:60]}", "blocked_ssrf_redirect_to_internal"); return ""
        _b = _page_blocked(page)                              # audit A8: a 429/CAPTCHA/wall is NOT empty content
        if _b:
            run.unavailable(f"web_fetch:{url[:60]}", f"blocked:{_b}"); return ""
        page.wait_for_timeout(3000)
        last = -1
        for _ in range(scrolls):                              # scroll to bottom until height stabilizes
            try:
                h = page.evaluate("document.body.scrollHeight")
                page.evaluate("window.scrollTo(0, document.body.scrollHeight)")
            except Exception:
                h = 0
            page.wait_for_timeout(1100)
            if h == last:
                break
            last = h
        for label in ("Team", "About", "People", "Leadership", "Our Team", "Who We Are"):   # SPA nav buttons
            try:
                el = page.query_selector(f"text=/^\\s*{label}\\s*$/i")
                if el:
                    el.click(timeout=3000); page.wait_for_timeout(2200)
                    page.evaluate("window.scrollTo(0, document.body.scrollHeight)"); page.wait_for_timeout(1200)
            except Exception:
                pass
        run.event("web_render_deep", data={"url": url})
        try: return page.inner_text("body")[:22000]
        except Exception: return ""
    except Exception:
        return ""


def _dork_queries(subj):
    name = subj["name"]; qn = f'"{name}"'
    firm = (subj.get("hints", {}).get("firm") or [None])[0]
    geo = (subj.get("hints", {}).get("geo") or [None])[0]
    gh = (subj.get("handles") or {}).get("github")
    qs = [qn, f"{qn} {firm}" if firm else None, f"{qn} {geo}" if geo else None,
          f"{qn} (resume OR CV OR portfolio)", f"{qn} filetype:pdf", f"{name} filetype:pdf",
          f"{qn} (about OR bio OR profile)", f"{qn} (interview OR podcast OR talk OR press)",
          f"{qn} (blog OR medium OR substack OR website)",
          # SOCIAL-PROFILE dorks — head-to-head proved headless Google surfaces the CORRECT handle for these
          # (the bare "<name>" query ranks the big namesake instead). Runs through the same Google/Bing SERP.
          f"{name} instagram", f"{name} linkedin", f"{name} (twitter OR x.com OR tiktok OR youtube)"]
    if gh: qs.append(f'"{gh}" -site:github.com')
    if firm: qs.append(f"{firm} (team OR leadership OR founders OR about)")   # surface the company site + colleagues
    for e in subj.get("emails", [])[:1]: qs.append(f'"{e}"')
    return list(dict.fromkeys([q for q in qs if q]))


def _name_tok_hit(tok, text):
    """Word-boundary containment for a name TOKEN — tightens over `tok in text` so short/common name
    tokens ('Ana'/'Sam') stop over-matching namesakes ('banana'/'Samsung'). The \\b boundary makes even
    2-char tokens safe ('Li' matches 'Li' but not 'Lin'/'link'), so CJK/short surnames keep recall."""
    return len(tok) >= 2 and re.search(r"\b" + re.escape(tok) + r"\b", text, re.I) is not None


def _relevance(text, subj):
    """name-gate + hint corroboration (defamation guard). Returns (relevant, STRONG, signals).
    STRONG = name AND a hint both present → the REAL subject, safe to extract. name-only = namesake-prone."""
    low = (text or "").lower()
    # Keep ALL >=2-char name tokens (word-boundary makes short ones safe) — so an all-short (CJK/Vietnamese) name
    # isn't gated to zero AND a real token ("Li" in "Li Wei") isn't dropped, keeping the full-name gate precise.
    parts = [p.lower() for p in subj["name"].split() if len(p) >= 2]
    name_hit = bool(parts) and all(_name_tok_hit(p, low) for p in parts)
    hints = [h.lower() for h in (subj.get("hints", {}).get("firm", []) + subj.get("hints", {}).get("geo", []))]
    hints += [str(h).lower() for h in (subj.get("handles") or {}).values() if h]
    hints += [e.lower() for e in subj.get("emails", [])]
    hint_hit = any(h and h in low for h in hints)
    sigs = (["name_match"] if name_hit else []) + (["bio_match"] if hint_hit else [])
    return (name_hit or hint_hit), (name_hit and hint_hit), sigs


def _self_published(host, personal_domain, subject_name):
    """True if HOST is a page the SUBJECT controls — their own personal domain (as discovered, stored
    as a full URL) or a self-publishing platform (medium/substack/wordpress/blogspot/dev.to/hashnode/
    notion.site/github.io), or a domain carrying their name. Its claims are SELF-REPORT → carry
    claim_declared (never verifies, caps at REPORTED), never bio_match — a subject's own site can't
    corroborate itself toward VERIFIED."""
    host = (host or "").lower()
    if not host:
        return False
    if personal_domain:
        pd = re.sub(r"^https?://(www\.)?", "", personal_domain).split("/")[0].lower()
        if pd and (host == pd or host.endswith("." + pd)):
            return True
    if any(p in host for p in ("medium.com", "substack.com", "wordpress.com", "blogspot.",
                               "dev.to", "hashnode.", "notion.site", "github.io")):
        return True
    tokens = [re.sub(r"[^a-z0-9]", "", p.lower()) for p in (subject_name or "").split() if len(p) > 1]
    hostkey = re.sub(r"[^a-z0-9]", "", host)
    # Require the CONCATENATED full name as a contiguous substring (not each token anywhere) — else short tokens
    # over-match: "Sam Ng" wrongly deems samsung.com self-published and strips a real employer page's bio_match.
    return bool(tokens) and "".join(tokens) in hostkey


def _extract_content(run, url):
    """Fetch a page/doc → clean main text. HTML via trafilatura, PDF via pypdf. '' if blocked/empty."""
    if not _ssrf_safe(url):                                    # A11: never fetch a discovered internal/private URL
        run.unavailable(f"web_fetch:{url[:60]}", "blocked_ssrf_internal_address"); return ""
    r = None
    for _ in range(4):                                         # A11: follow redirects MANUALLY, re-gating each hop —
        r = run.http("get", url, headers={"User-Agent": UA}, timeout=25, follow_redirects=False)
        if not r:
            return ""                                          # a public URL can 302→internal, so the guard MUST
        if getattr(r, "status_code", 0) in (301, 302, 303, 307, 308):   # re-run on every Location before following
            loc = (r.headers.get("location") if hasattr(r, "headers") else "") or ""
            nxt = urljoin(url, loc)
            if not loc or not _ssrf_safe(nxt):
                run.unavailable(f"web_fetch:{url[:60]}", "blocked_ssrf_redirect_to_internal"); return ""
            url = nxt; continue
        break
    if not r or getattr(r, "status_code", 0) != 200 or not getattr(r, "content", None):
        return ""
    ct = (r.headers.get("content-type", "") if hasattr(r, "headers") else "").lower()
    if "pdf" in ct or url.lower().endswith(".pdf"):
        try:
            import io, pypdf
            rd = pypdf.PdfReader(io.BytesIO(r.content))
            return "\n".join((pg.extract_text() or "") for pg in rd.pages[:15])[:8000]
        except Exception:
            return ""
    try:
        import trafilatura
        return (trafilatura.extract(r.text, include_comments=False, include_tables=False) or "")[:8000]
    except Exception:
        return ""


def tier_web_research(run, subj, log, config=None):
    """FIRST-PRINCIPLES web discovery: headless Google/Bing DORKS → name-gated results → follow the links
    that matter (personal site / docs / articles) → EXTRACT their content (HTML via trafilatura, PDF via
    pypdf) → facts that feed the inference stage. This is the layer a bare name-search (and subject) missed."""
    try:
        from playwright.sync_api import sync_playwright
    except Exception as e:
        run.unavailable("web_research", f"playwright_missing:{type(e).__name__}"); return {}
    queries = _dork_queries(subj)
    results, seen = [], set()
    follow_budget = int((config or {}).get("web_follow", 12))
    serp_pages = int((config or {}).get("serp_pages", 1))     # how many SERP pages to page through per dork (Google + DDG)
    name0 = (subj["name"].split() or [""])[0].lower()
    ghh = str((subj.get("handles") or {}).get("github") or "").lower()
    firm = (subj.get("hints", {}).get("firm") or [None])[0]
    firmkey = re.sub(r"[^a-z0-9]", "", firm.lower()) if firm else None
    personal_domain = firm_domain = None
    followed, colleague_names = 0, []
    try:
        with sync_playwright() as p:
            b = p.chromium.launch(headless=True, args=["--no-sandbox", "--disable-gpu", "--disable-blink-features=AutomationControlled"])
            ctx = b.new_context(user_agent=UA, locale="en-US", viewport={"width": 1366, "height": 900})
            ctx.add_init_script("Object.defineProperty(navigator,'webdriver',{get:()=>undefined})")
            page = ctx.new_page()
            # PHASE 1 — SERP dorks on headless google.com (SerpAPI-like), PAGINATED to serp_pages per dork.
            for q in queries:
                hits = _serp(page, "google", q, 25, run, pages=serp_pages); eng = "google"
                if not hits:
                    hits = _serp(page, "bing", q, 25, run, pages=serp_pages); eng = "bing"
                new = 0
                for h in hits:
                    u = h["url"].split("?")[0].rstrip("/")
                    if u in seen: continue
                    seen.add(u); h["url"] = u; results.append(h); new += 1
                log(f"dork[{eng}]: {q!r} → {len(hits)} results ({new} new) [≤{serp_pages}pg]")
                page.wait_for_timeout(1000)
            # PHASE 1b — anonymous DuckDuckGo-lite pass, PAGINATED. Independent index (no CAPTCHA, $0) → surfaces
            # SOCIAL-PROFILE URLs (esp. the correct Instagram handle) + long-tail sites/docs google/bing miss.
            # Covers the SAME dork intents (name / social / resume-doc), so it's a full second-source sweep.
            hints_all = ((subj.get("hints", {}).get("firm") or []) + (subj.get("hints", {}).get("geo") or []))
            nm = subj["name"]
            ddg_qs = [nm, f"{nm} instagram", f"{nm} linkedin", f"{nm} (twitter OR x.com OR tiktok OR youtube)",
                      f"{nm} (resume OR CV OR portfolio OR profile)", f"{nm} filetype:pdf"] + [f"{nm} {h}" for h in hints_all[:2]]
            for q in dict.fromkeys(ddg_qs):
                dh = _ddg_lite(run, q, 25, pages=serp_pages)
                new = 0
                for h in dh:
                    u = h["url"].split("?")[0].rstrip("/")
                    if u in seen: continue
                    seen.add(u); h["url"] = u; results.append(h); new += 1
                log(f"dork[ddg_lite]: {q!r} → {len(dh)} results ({new} new) [≤{serp_pages}pg]")
                page.wait_for_timeout(1600)
            # record + name-gate; discover personal + firm domain STRICTLY from the Google results (no guessing)
            for r in results:
                rel, strong, sigs = _relevance(f"{r['title']} {r['snippet']} {r['url']}", subj)
                host = re.sub(r"^https?://(www\.)?", "", r["url"]).split("/")[0]
                run.fact(f"web_result:{host}", f"{r['title']} — {r['url']} :: {r['snippet'][:140]}",
                         tier=REPORTED if strong else (INFERRED if rel else BOUNDARY), source_url=r["url"], signals=sigs)
                plat = scan.classify(r["url"])
                if plat and strong:
                    run.account(plat, r["url"], tier=REPORTED, corroboration=sigs, source_category="web")
                nonsocial = not any(s in host for s in SOCIAL_HOSTS)
                if nonsocial and (name0 in host.replace("-", "") or (ghh and ghh in host)):
                    personal_domain = personal_domain or r["url"]
                if firmkey and nonsocial and not _deny_extract(r["url"]) and firmkey in host.replace(".", "").replace("-", ""):
                    firm_domain = firm_domain or host      # the firm site as returned by Google
            # PHASE 2 — follow the links that MATTER, RENDERED in the browser (JS executes). Rank strong
            # (name+hint) first, then DOCUMENTS (pdf/doc), then any name-relevant page — so a hint-less subject
            # (no firm/geo) still gets its sites+docs extracted instead of 0 (was gated on strong=name AND hint).
            cand = []
            for r in results:
                rel, strong, _ = _relevance(f"{r['title']} {r['snippet']} {r['url']}", subj)
                host = re.sub(r"^https?://(www\.)?", "", r["url"]).split("/")[0]
                if any(s in host for s in SOCIAL_HOSTS) or _deny_extract(r["url"]) or not (rel or strong):
                    continue
                is_doc = r["url"].lower().split("?")[0].endswith((".pdf", ".doc", ".docx"))
                cand.append(((0 if strong else 1, 0 if is_doc else 1), r["url"]))   # strong → docs → rel
            cand.sort(key=lambda x: x[0])
            to_follow = list(dict.fromkeys(u for _, u in cand))
            if personal_domain:
                to_follow = [personal_domain] + [u for u in to_follow if u != personal_domain]
            has_disambig = bool(firm) or bool((subj.get("hints", {}).get("geo") or [])) or bool(personal_domain)
            eff_budget = follow_budget if has_disambig else min(follow_budget, 12)  # don't extract 40 namesakes for a bare name
            for url in list(dict.fromkeys(to_follow))[:eff_budget]:
                txt = _render_extract(page, run, url)
                if txt and len(txt) > 120:
                    host = re.sub(r"^https?://(www\.)?", "", url).split("/")[0]
                    # GATE the extracted doc by whether it actually corroborates the subject (name+hint), not just
                    # contains the name. A deep name-ONLY doc (merit list, payroll, shareholder register) is a
                    # NAMESAKE candidate → BOUNDARY: kept as a fact (keep-all) but NOT fed to the LLM as subject truth.
                    rel, strong, sigs = _relevance(txt[:3000], subj)
                    tier = REPORTED if strong else BOUNDARY
                    # SELF-PUBLISHED (subject's own site/blog/platform) = self-report → bio_match can't
                    # launder it toward VERIFIED; demote the corroborating signal to claim_declared.
                    if _self_published(host, personal_domain, subj["name"]):
                        sigs = ["claim_declared" if s == "bio_match" else s for s in sigs]
                    run.fact(f"web_content:{host}", txt[:1600], tier=tier, source_url=url, signals=(sigs or ["name_match"]))
                    followed += 1; log(f"rendered+extracted {len(txt)}c [{tier}] ← {url}")
                else:
                    run.unavailable(f"web_fetch:{url[:60]}", "empty_or_blocked")
            # PHASE 3 — firm-site crawl (domain from Google). SPA-AWARE: deep-scroll the homepage, then follow
            # the site's OWN team/about nav links (often client-routes/anchors that 404 on a direct /team hit).
            if firm_domain:
                log(f"firm site (from Google): {firm_domain} — deep-rendering homepage + its team/about links")

                def _mine(url, txt):
                    if txt and len(txt) > 60:
                        mhost = re.sub(r"^https?://(www\.)?", "", url).split("/")[0]
                        # a real third-party firm/org site stays bio_match; only the subject's OWN site is self-report.
                        msig = "claim_declared" if _self_published(mhost, personal_domain, subj["name"]) else "bio_match"
                        run.fact(f"firm_page:{url.replace('https://', '')[:70]}", txt[:2400], tier=REPORTED, source_url=url, signals=[msig])
                        for nm in _person_names(txt):
                            if nm.lower() != subj["name"].lower() and nm not in colleague_names:
                                colleague_names.append(nm)

                _mine(f"https://{firm_domain}/", _render_deep(page, run, f"https://{firm_domain}/"))
                try:                                             # the site's OWN team/about/people links
                    links = page.eval_on_selector_all("a", "els => els.map(a => ({t:(a.innerText||'').trim(), h:a.href}))")
                except Exception:
                    links = []
                team_links = []
                for l in links:
                    blob = f"{l.get('t', '')} {l.get('h', '')}".lower()
                    if firm_domain in (l.get("h") or "") and any(k in blob for k in ("team", "about", "people", "leadership", "founder", "who-we-are", "who we are")):
                        if l["h"] not in team_links:
                            team_links.append(l["h"])
                log(f"firm nav team/about links: {team_links[:6]}")
                for tl in team_links[:5]:
                    _mine(tl, _render_deep(page, run, tl))
                for c in colleague_names[:25]:
                    run.fact(f"firm_colleague:{c}", f"listed on {firm} site ({firm_domain})", tier=REPORTED,
                             source_url=f"https://{firm_domain}", signals=["bio_match"])
                log(f"firm colleagues (rendered) from {firm_domain}: {colleague_names[:15]}")
            elif firm:
                run.unavailable("firm_site", f"not_found_in_google_results (dorked '{firm} team/about')")
            ctx.close(); b.close()
    except Exception as e:
        run.unavailable("web_research", f"error:{type(e).__name__}:{str(e)[:60]}")
    out = {"queries": len(queries), "results": len(results), "extracted": followed, "personal_site": personal_domain,
           "firm_domain": firm_domain, "colleague_names": colleague_names}
    log(f"web_research: {len(queries)} dorks · {len(results)} results · {followed} rendered+extracted · "
        f"firm={firm_domain} · colleagues={len(colleague_names)}")
    return out


# ── authenticated LinkedIn tier (Voyager API intercept — champion documentary layer, from li_deep.py) ──
def tier_linkedin_auth(run, subj, log, li_cookies, handle=None, config=None):
    handle = handle or (subj.get("handles") or {}).get("linkedin")
    if not handle:                              # NEVER guess a first-name account — that misattributes a stranger
        run.unavailable("linkedin", "no_confirmed_handle (won't guess a first-name account)"); return {}
    try:
        from playwright.sync_api import sync_playwright
    except Exception as e:
        run.unavailable("linkedin", f"playwright_missing:{type(e).__name__}"); return {}
    cap, out = [], {"handle": handle, "mode": None}
    # PRIMARY = CDP-attach to the operator's OWN already-logged-in browser (li_at cookie-inject rotates & logs you out).
    cdp_url = (config or {}).get("cdp_url") or os.environ.get("CDP_URL") or "http://localhost:9222"
    try:
        import httpx
        cdp_live = "Browser" in httpx.get(cdp_url.rstrip("/") + "/json/version", timeout=4).text
    except Exception:
        cdp_live = False
    paths = [f"/in/{handle}/", f"/in/{handle}/details/experience/", f"/in/{handle}/details/education/", f"/in/{handle}/details/skills/"]

    def _read(page):
        page.on("response", lambda r: (lambda j: cap.append(j) if j else None)(safe_json(r))
                if ("voyager/api" in r.url or "graphql" in r.url) else None)
        try:
            page.goto("https://www.linkedin.com/feed/", wait_until="domcontentloaded", timeout=45000); page.wait_for_timeout(4000)
        except Exception: pass
        if any(x in page.url for x in ("/login", "/authwall", "/checkpoint", "/uas/login")):
            return False
        for path in paths:
            try:
                page.goto(f"https://www.linkedin.com{path}", wait_until="domcontentloaded", timeout=45000)
                page.wait_for_timeout(5500); page.mouse.wheel(0, 1800); page.wait_for_timeout(2500)
            except Exception: pass
            _b = _page_blocked(page)                          # audit A8: a 429/checkpoint ≠ empty — stop, don't hammer
            if _b:                                            # session is valid (feed loaded); we're throttled/walled
                run.unavailable(f"linkedin:{handle}", f"blocked:{_b}"); return True
        try: page.screenshot(path=str(run.dir / "artifacts" / "linkedin.png"), full_page=True)
        except Exception: pass
        return True

    if cdp_live:
        out["mode"] = "cdp_attach"
        try:
            with sync_playwright() as p:
                browser = p.chromium.connect_over_cdp(cdp_url, timeout=15000)
                ctx = browser.contexts[0] if browser.contexts else browser.new_context()
                page = ctx.new_page()                       # a NEW TAB in the real logged-in session — no cookie, no rotation
                ok = _read(page)
                try: page.close()                           # close OUR tab only; NEVER the operator's browser
                except Exception: pass
                if not ok:
                    run.unavailable(f"linkedin:{handle}", "cdp_browser_not_logged_in (log into LinkedIn in the :9222 Brave)")
        except Exception as e:
            run.unavailable(f"linkedin_cdp:{handle}", f"error:{type(e).__name__}:{str(e)[:60]}")
    elif "li_at" in li_cookies:
        out["mode"] = "cookie_inject_fallback"              # less-safe (rotation risk) — only when no CDP browser is up
        try:
            with sync_playwright() as p:
                args = ["--no-sandbox", "--disable-gpu", "--no-first-run", "--no-default-browser-check", "--disable-blink-features=AutomationControlled"]
                ctx = p.chromium.launch_persistent_context(str(ROOT / "_li_profile"), headless=True, timeout=60000, args=args,
                                                           user_agent=UA, viewport={"width": 1440, "height": 1000}, locale="en-US")
                ctx.add_init_script("Object.defineProperty(navigator,'webdriver',{get:()=>undefined})")
                ctx.add_cookies(_pw_cookies(li_cookies, ".linkedin.com"))
                _read(ctx.pages[0] if ctx.pages else ctx.new_page()); ctx.close()
        except Exception as e:
            run.unavailable(f"linkedin:{handle}", f"error:{type(e).__name__}:{str(e)[:60]}"); return out
    else:
        run.unavailable(f"linkedin:{handle}", "no_cdp_and_no_cookie (start: brave-browser --remote-debugging-port=9222 & log into LinkedIn)")
        return out
    log(f"linkedin acquire mode={out['mode']} · voyager_json={len(cap)}")
    if not cap:
        run.unavailable("linkedin_voyager", "no_voyager_json (session expired / challenge)"); return out
    def dr(d):
        rng = d.get("dateRange") or {}; s = (rng.get("start") or {}).get("year"); e = (rng.get("end") or {}).get("year")
        return f"{s or '?'}–{e or 'present'}" if (s or e) else ""
    src = f"https://linkedin.com/in/{handle}"
    # NOT auto-VERIFIED: reading /in/{handle} via the session doesn't prove it's the subject until the profile
    # name is confirmed (the Voyager included[] parse that would extract the name is pending — audit finding).
    run.account("linkedin", f"https://www.linkedin.com/in/{handle}/", handle=handle, tier=REPORTED,
                corroboration=["name_match"], source_category="social")
    def _txt(v):                                # dash component text node → plain str (handles nested {text:{text}})
        if isinstance(v, str): return v
        if isinstance(v, dict):
            t = v.get("text")
            if isinstance(t, str): return t
            if isinstance(t, dict) and isinstance(t.get("text"), str): return t["text"]
        return ""
    def _when(e):                               # timeframe: dateRange years, else a caption/metadata component
        return (dr(e) or _txt(e.get("caption")) or _txt(e.get("metadata")) or "").strip()
    # Voyager dash responses are an ENTITY GRAPH: entities live under included[] keyed by a $type discriminator.
    # The old flat title+companyName predicate matched ~0 (company is a URN; display text is in subtitle/titleV2
    # component nodes). Collect top-level included[] entities; fall back to a walk for legacy flat payloads.
    _pred = lambda d: isinstance(d, dict) and (isinstance(d.get("$type"), str) or "titleV2" in d
                                               or isinstance(d.get("companyName"), str) or isinstance(d.get("schoolName"), str))
    ents = []
    for j in cap:
        if not isinstance(j, dict): continue
        inc = j.get("included")
        if isinstance(inc, list): ents += [e for e in inc if isinstance(e, dict)]
        else: _walk(j, _pred, ents, cap_n=6000)
    def _title(e):   return ((e.get("title") if isinstance(e.get("title"), str) else _txt(e.get("titleV2"))) or "").strip()
    def _company(e): return ((e.get("companyName") if isinstance(e.get("companyName"), str) else _txt(e.get("subtitle"))) or "").strip()
    def _school(e):  return ((e.get("schoolName") if isinstance(e.get("schoolName"), str) else _txt(e.get("titleV2"))) or "").strip()
    # education first, so a school seen only as a generic component isn't also emitted as employment
    eseen, schools = set(), set()
    for e in ents:
        t = str(e.get("$type", ""))
        if "Education" not in t and "School" not in t: continue
        school = _school(e)
        if not school or school == "string" or school.startswith("com.linkedin") or school in eseen: continue
        eseen.add(school); schools.add(school.lower())
        degree = (_txt(e.get("degreeName")) or _txt(e.get("subtitle")) or "").strip()   # _txt: crash-safe on dict/int
        field = _txt(e.get("fieldOfStudy")).strip()
        run.fact(f"li_education:{school}", (f"{degree} {field} {_when(e)}".strip() or school),
                 tier=REPORTED, source_url=src, signals=["identity_declared", "bio_match"])
    # positions: $type-typed Position, or a generic timeline component (title + company-like subtitle + a timeframe)
    pseen = set()
    for e in ents:
        t = str(e.get("$type", "")); title = _title(e); company = _company(e); when = _when(e)
        is_pos = "Position" in t
        if not is_pos and not any(x in t for x in ("Education", "School", "Skill")):
            # untyped component: require a real companyUrn — an untyped EDUCATION card also has title/subtitle/when,
            # so keying off `when` misfiled "Stanford @ MS, CS" as employment; a schoolUrn is not a companyUrn.
            is_pos = bool(title and company and e.get("companyUrn"))
        if not is_pos or not title or not company or company.startswith("com.linkedin") or company.lower() in schools: continue
        k = (title, company)
        if k in pseen: continue
        pseen.add(k)
        loc = _txt(e.get("locationName")).strip()
        run.fact(f"li_experience:{company}", f"{title} @ {company} {when} {loc}".strip(),
                 tier=REPORTED, source_url=src, signals=["identity_declared", "bio_match"])
    # skills: $type contains Skill → name (flat) or titleV2 component
    snames = set()
    for e in ents:
        if "Skill" not in str(e.get("$type", "")): continue
        nm = ((e.get("name") if isinstance(e.get("name"), str) else _title(e)) or "").strip()
        if nm and not nm.startswith("com.linkedin"): snames.add(nm)
    snames = sorted(snames)
    if snames: run.fact("li_skills", ", ".join(snames[:40]), tier=REPORTED, source_url=src)
    # headline / location / industry from the Profile entity (flat legacy or dash)
    for e in ents:
        if not e.get("headline") or not (e.get("firstName") or e.get("publicIdentifier")): continue
        for fld, key in (("li_headline", "headline"), ("li_location", "geoLocationName"), ("li_industry", "industryName")):
            if e.get(key): run.fact(fld, str(e[key])[:300], tier=REPORTED, source_url=src)
        break
    minis = []; [_walk(j, lambda d: isinstance(d, dict) and d.get("firstName") and d.get("lastName") and d.get("occupation"), minis) for j in cap]
    first = (subj["name"].split() or [""])[0].lower(); rseen = set(); rel = 0
    for mn in minis:
        nm = f"{mn.get('firstName')} {mn.get('lastName')}"
        if nm in rseen or nm.lower().startswith(first): continue
        rseen.add(nm); run.fact("li_related_person", f"{nm} — {(mn.get('occupation') or '')[:60]}", tier=INFERRED, source_url=src); rel += 1
    out.update({"voyager_json": len(cap), "positions": len(pseen), "education": len(eseen), "skills": len(snames), "related": rel})
    log(f"linkedin: {len(cap)} voyager · {len(pseen)} positions · {len(eseen)} edu · {len(snames)} skills · {rel} related")
    return out


# ── authenticated X/Twitter tier (GraphQL intercept — champion behavioral/graph layer, from x_browser.py) ──
def tier_x_auth(run, subj, log, x_cookies, handle=None, config=None):
    handle = handle or (subj.get("handles") or {}).get("twitter") or (subj.get("handles") or {}).get("x")
    if not handle:                              # NEVER guess a first-name account — that misattributes a stranger
        run.unavailable("x", "no_confirmed_handle (won't guess a first-name account)"); return {}
    if "auth_token" not in x_cookies:
        run.unavailable(f"x:{handle}", "no_auth_token (need auth_token + ct0)"); return {}
    try:
        from playwright.sync_api import sync_playwright
    except Exception as e:
        run.unavailable("x", f"playwright_missing:{type(e).__name__}"); return {}
    cap, out = [], {"handle": handle}
    try:
        with sync_playwright() as p:
            args = ["--disable-blink-features=AutomationControlled", "--no-sandbox", "--disable-gpu"]
            try: b = p.chromium.launch(headless=True, channel="chromium", args=args)
            except Exception: b = p.chromium.launch(headless=True, args=args)
            ctx = b.new_context(user_agent=UA, viewport={"width": 1440, "height": 1000}, locale="en-US")
            ctx.add_init_script("Object.defineProperty(navigator,'webdriver',{get:()=>undefined})")
            for dom in (".x.com", ".twitter.com"): ctx.add_cookies(_pw_cookies(x_cookies, dom))
            page = ctx.new_page()
            page.on("response", lambda r: (lambda j: cap.append(j) if j else None)(safe_json(r))
                    if ("graphql" in r.url or "UserBy" in r.url or "UserTweets" in r.url) else None)
            try:
                page.goto(f"https://x.com/{handle}", wait_until="domcontentloaded", timeout=45000); page.wait_for_timeout(6000)
                for _ in range(4): page.mouse.wheel(0, 3000); page.wait_for_timeout(2200)
            except Exception as e:
                run.unavailable(f"x:{handle}", f"nav_error:{type(e).__name__}")
            try: page.screenshot(path=str(run.dir / "artifacts" / "x_profile.png"), full_page=False)
            except Exception: pass
            if any(x in page.url for x in ("/login", "i/flow/login", "/account/access")):
                run.unavailable(f"x:{handle}", "session_invalid_or_challenge"); ctx.close(); b.close(); return out
            _b = _page_blocked(page)                          # audit A8: a 429/challenge ≠ an empty profile
            if _b:
                run.unavailable(f"x:{handle}", f"blocked:{_b}"); ctx.close(); b.close(); return out
            users = []; [_walk(j, lambda d: isinstance(d, dict) and "screen_name" in d and "followers_count" in d, users) for j in cap]
            me = next((u for u in users if u.get("screen_name", "").lower() == handle.lower()), None)
            src = f"https://x.com/{handle}"
            if me:
                sigs = ["name_match"] if _name_tok_hit((subj["name"].split() or [""])[0].lower(), me.get("name") or "") else []
                if any(h in (me.get("description", "") or "").lower() for h in subj.get("hints", {}).get("firm", [])): sigs.append("bio_match")
                run.account("twitter", src, handle=handle, tier=VERIFIED if len(set(sigs)) >= 2 else REPORTED,
                            corroboration=sigs or ["name_match"], source_category="social")
                for fld, v in (("x_name", me.get("name")), ("x_bio", me.get("description")), ("x_followers", me.get("followers_count")),
                               ("x_following", me.get("friends_count")), ("x_tweets_count", me.get("statuses_count")),
                               ("x_location", me.get("location")), ("x_created", me.get("created_at"))):
                    if v not in (None, ""): run.fact(fld, v, source_url=src, tier=REPORTED)
            tweets = []; [_walk(j, lambda d: isinstance(d, dict) and isinstance(d.get("full_text"), str) and "entities" in d, tweets) for j in cap]
            seen, edge_ct = set(), 0
            for t in tweets:
                tid = t.get("id_str") or t.get("full_text", "")[:40]
                if tid in seen: continue
                seen.add(tid); txt = t.get("full_text", ""); ent = t.get("entities", {}) or {}
                rep = t.get("in_reply_to_screen_name")
                if rep and rep.lower() != handle.lower():
                    run.edge(rep, "responded_to", evidence=f"@{handle} replied to @{rep}: {txt[:50]}", signals=["reply"], tier=REPORTED); edge_ct += 1
                for um in ent.get("user_mentions", []) or []:
                    sn = um.get("screen_name")
                    if sn and sn.lower() != handle.lower():
                        run.edge(sn, "mentions", evidence=f"@{handle} mentioned @{sn}: {txt[:40]}", signals=["mention"], tier=REPORTED); edge_ct += 1
                m = re.match(r"RT @(\w+)", txt)
                if m and m.group(1).lower() != handle.lower():
                    run.edge(m.group(1), "reposted", evidence=f"@{handle} reposted @{m.group(1)}", signals=["repost"], tier=REPORTED); edge_ct += 1
                run.fact("x_tweet", txt[:200], source_url=src, tier=REPORTED)
            out.update({"graphql_json": len(cap), "tweets": len(seen), "interaction_edges": edge_ct})
            log(f"x/twitter: {len(cap)} graphql · {len(seen)} tweets · {edge_ct} interaction edges")
            ctx.close(); b.close()
    except Exception as e:
        run.unavailable(f"x:{handle}", f"error:{type(e).__name__}:{str(e)[:60]}")
    return out


# ── the geo/entity INFERENCE stage — the champion "smart" layer, made reproducible ───────────
def stage_infer(run, subj, log):
    # exclude llm_* and prior inferred_* facts: the LLM's guess about its own input is NOT an independent
    # corroboration signal (audit finding: circular verification laundered hallucinations into VERIFIED).
    texts = [(f["field"], str(f["value"])) for f in run.facts if not f["field"].startswith(("llm_", "inferred_"))]
    cap = run.dir / "artifacts" / "captions.txt"
    if cap.exists(): texts.append(("ig_captions", cap.read_text()[:20000]))
    hits = {}   # (kind, value) -> {"srcs": set, "sigs": set, "evidence": str}
    for src, txt in texts:
        low = (txt or "").lower()
        for pat, kind, value in GAZETTEER:
            m = re.search(pat, low)
            if not m: continue
            h = hits.setdefault((kind, value), {"srcs": set(), "sigs": set(), "evidence": ""})
            sig = _source_signal(src)
            h["srcs"].add(src.split(":")[0]); h["sigs"].add(sig)
            if not h["evidence"]: h["evidence"] = f"'{m.group(0)}' in {src}"
    for src, txt in texts:                      # generic 📍/based-in patterns -> INFERRED (single, weak)
        for pat, kind in GENERIC:
            for g in re.findall(pat, txt or ""):
                v = g.strip().title()
                h = hits.setdefault((kind, v), {"srcs": set(), "sigs": set(), "evidence": ""})
                h["srcs"].add(src.split(":")[0]); h["sigs"].add(_source_signal(src))
                if not h["evidence"]: h["evidence"] = f"'{g.strip()}' in {src}"
    for (kind, value), h in sorted(hits.items()):
        sigs = h["sigs"]
        earned = bool(sigs & STRONG_SINGLE) or len(sigs - WEAK_ONLY) >= 2
        tier = VERIFIED if earned else (REPORTED if (sigs - WEAK_ONLY) else INFERRED)
        run.fact(f"inferred_{kind}", f"{value}  [{h['evidence']}; {len(h['srcs'])} independent source(s): {sorted(h['srcs'])}]",
                 tier=tier, signals=sorted(sigs))
        log(f"INFER {kind}={value} · sources={sorted(h['srcs'])} · signals={sorted(sigs)} · {tier.upper()}")


# ── AI PARSE stage — feed collected unstructured text to gpt-5-mini → STRUCTURED intelligence ──
# Authenticated / bio sources — always fed to the LLM (they're already subject-anchored: an authed IG/LI/X/GitHub
# read, or a gravatar). Web-DERIVED text (web_result/web_content/firm_page) is instead tier-GATED below, so deep
# name-only namesake docs never enter the subject synthesis.
_LLM_TEXT_FIELDS = ("li_experience", "li_education", "li_headline", "li_skills", "x_bio", "x_tweet",
                    "ig_bio", "ig_captions", "github_bio", "github_company", "github_location", "gravatar_name")
_LLM_WEB_DERIVED = ("web_result", "web_content", "firm_page")
# Network facts (mutual follows, co-tag clusters, family candidates, per-mutual profiles) → the LLM draws
# NAME-LEVEL CONCLUSIONS from them (who is family, what each community is, region/language, notable ties).
_LLM_NET_FIELDS = ("ig_mutual", "network_family", "ig_community_cluster", "mutual_profile", "ig_mutual_count",
                   "network_shared_employer", "network_shared_location", "network_triangulation", "network_community_center")


def stage_llm_parse(run, subj, log, config=None):
    """The 'parse it with AI' stage: send everything the engine collected (web/firm/bio/social text) to
    gpt-5-mini and extract STRUCTURED facts — employers, education, roles, projects, colleagues, skills,
    locations + a factual summary. Namesake-guarded in the prompt; every field must be text-supported."""
    if (config or {}).get("no_llm"):
        return {}
    token = _az_token()
    if not token:
        run.unavailable("llm_parse", "no_az_token (run: az login)"); return {}
    has_hints = bool((subj.get("hints", {}).get("firm") or []) + (subj.get("hints", {}).get("geo") or []))
    chunks, net_chunks = [], []
    for f in run.facts:
        fld = f["field"]
        if any(fld.startswith(t) for t in _LLM_WEB_DERIVED):
            # gate ALL web-derived text by relevance tier: strong (name+hint) always; with NO hints, a distinctive
            # name match (INFERRED) qualifies — but a BOUNDARY name-only doc (namesake merit list/payroll) is EXCLUDED
            # so deep hint-less pages can't flip the synthesis to a stranger who shares the name.
            if f["tier"] == REPORTED or (not has_hints and f["tier"] != BOUNDARY):
                chunks.append(f"[{fld}] {f['value']}")
        elif any(fld.startswith(t) for t in _LLM_TEXT_FIELDS):
            chunks.append(f"[{fld}] {f['value']}")
        elif any(fld.startswith(t) for t in _LLM_NET_FIELDS):
            net_chunks.append(f"[{fld}] {f['value']}")
    corpus = "\n".join(chunks)[:16000]
    net_corpus = "\n".join(net_chunks)[:6000]
    if len(corpus) < 80 and len(net_corpus) < 80:
        run.unavailable("llm_parse", "no_text_collected_yet"); return {}

    def _flat(items, n):                       # coerce list items (str OR dict) to clean strings for join()
        out = []
        for x in (items or [])[:n]:
            if isinstance(x, str): out.append(x)
            elif isinstance(x, dict): out.append(str(x.get("name") or x.get("value") or next((v for v in x.values() if v), "")))
            else: out.append(str(x))
        return [s for s in out if s]

    sysp = ("You are a precise OSINT analyst. The SUBJECT is ONE specific person; the text may ALSO contain unrelated "
            "people who share the name (namesakes in other fields/cities). Use the HINTS to identify the real subject and "
            "IGNORE namesakes (e.g. if the subject is in AI/tech, ignore a dentist or an unrelated company director of the "
            "same name). Extract ONLY facts explicitly supported AND about the real subject. "
            "You are ALSO given the subject's SOCIAL NETWORK — their mutual follows (reciprocal ties = the strongest "
            "signal), co-tag/community clusters, family candidates and per-mutual profile blurbs. From the NAMES and "
            "blurbs, draw NETWORK CONCLUSIONS: likely family (shared surname / relationship), what each community/circle "
            "actually is (e.g. 'Telugu film crew', 'college batchmates', 'a fashion/creator scene'), region + language + "
            "cultural signals inferable from the names, and any notable/prominent ties. Be explicit these are INFERENCES. "
            "Return STRICT JSON: "
            '{"current_role":"","employers":[{"name":"","role":"","when":""}],"education":[{"school":"","degree":""}],'
            '"skills":["string"],"projects":["string"],"colleagues":[{"name":"","note":""}],"locations":["string"],"summary":"",'
            '"network":{"family":[{"name":"","relation":""}],"close_ties":["string"],'
            '"communities":[{"label":"","members":["string"]}],"region_language":"","conclusion":""}}. '
            "skills/projects/locations/close_ties MUST be arrays of plain strings. Never invent; use empty when unknown.")
    umsg = f"SUBJECT: {subj['name']}\nHINTS: {subj.get('hints')}\n\nCOLLECTED TEXT:\n{corpus}"
    if net_corpus:
        umsg += f"\n\nSUBJECT'S SOCIAL NETWORK (mutual follows = reciprocal, co-tag clusters, family candidates, profiles):\n{net_corpus}"
    body = {"model": AZ_CHAT_MODEL,
            "messages": [{"role": "system", "content": sysp},
                         {"role": "user", "content": umsg}],
            "response_format": {"type": "json_object"}, "max_completion_tokens": 8000}
    import httpx
    try:
        r = httpx.post(f"{AZ_ENDPOINT}/openai/v1/chat/completions",
                       headers={"Authorization": f"Bearer {token}", "Content-Type": "application/json"}, json=body, timeout=120)
    except Exception as e:
        run.unavailable("llm_parse", f"error:{type(e).__name__}"); return {}
    if r.status_code != 200:
        run.unavailable("llm_parse", f"http_{r.status_code}:{r.text[:120]}"); return {}
    try:
        choice = r.json()["choices"][0]
        content = (choice.get("message") or {}).get("content")
        if not content:                              # reasoning model hit the token cap → content is null (NOT silent)
            run.unavailable("llm_parse", f"empty_completion:finish={choice.get('finish_reason')}"); return {}
        data = json.loads(content if content.strip().startswith("{") else re.search(r"\{.*\}", content, re.S).group(0))
    except Exception as e:
        run.unavailable("llm_parse", f"parse_error:{type(e).__name__}"); return {}
    run.add_cost(0.01)
    if isinstance(data.get("current_role"), str) and data["current_role"]:
        run.fact("llm_current_role", data["current_role"], tier=REPORTED, signals=["bio_match"])
    for e in (data.get("employers") or [])[:12]:
        if isinstance(e, dict) and e.get("name"): run.fact(f"llm_employer:{e['name']}", f"{e.get('role', '')} @ {e['name']} {e.get('when', '')}".strip(), tier=REPORTED, signals=["bio_match"])
    for e in (data.get("education") or [])[:8]:
        if isinstance(e, dict) and e.get("school"): run.fact(f"llm_education:{e['school']}", f"{e.get('degree', '')} @ {e['school']}".strip(), tier=REPORTED, signals=["bio_match"])
    if data.get("skills"): run.fact("llm_skills", ", ".join(_flat(data["skills"], 30)), tier=REPORTED)
    if data.get("projects"): run.fact("llm_projects", " · ".join(_flat(data["projects"], 20)), tier=REPORTED)
    if data.get("locations"): run.fact("llm_locations", ", ".join(_flat(data["locations"], 10)), tier=REPORTED)
    colleagues = [c.get("name") for c in (data.get("colleagues") or []) if isinstance(c, dict) and c.get("name")]
    for c in (data.get("colleagues") or [])[:15]:
        if isinstance(c, dict) and c.get("name"): run.fact(f"llm_colleague:{c['name']}", c.get("note", "collaborator"), tier=REPORTED, signals=["bio_match"])
    if data.get("summary"): run.fact("llm_summary", data["summary"], tier=REPORTED, signals=["bio_match"])
    # ── NETWORK CONCLUSIONS drawn from the mutual/community/family NAMES (kept as INFERENCES, never VERIFIED) ──
    net = data.get("network") or {}
    nfam = ncom = 0
    for fam in (net.get("family") or [])[:10]:
        if isinstance(fam, dict) and fam.get("name"):
            nfam += 1
            run.fact(f"llm_network_family:{fam['name']}", f"{fam.get('relation', 'relative')} (inferred from shared surname / reciprocal tie)",
                     tier=INFERRED, signals=["mutual_follow", "name_match"])
    for c in (net.get("communities") or [])[:6]:
        if isinstance(c, dict) and c.get("label"):
            ncom += 1
            run.fact(f"llm_network_community:{c['label']}", ", ".join(_flat(c.get("members"), 12)) or c["label"],
                     tier=INFERRED, signals=["mention"])
    if net.get("close_ties"): run.fact("llm_network_close_ties", ", ".join(_flat(net["close_ties"], 15)), tier=INFERRED, signals=["mutual_follow"])
    if net.get("region_language"): run.fact("llm_network_region_language", str(net["region_language"]), tier=INFERRED)
    if net.get("conclusion"): run.fact("llm_network_conclusion", str(net["conclusion"]), tier=INFERRED, signals=["mutual_follow"])
    log(f"llm_parse: role='{data.get('current_role', '')}' · {len(data.get('employers', []))} employers · "
        f"{len(data.get('education', []))} edu · {len(colleagues)} colleagues · {len(data.get('projects', []))} projects"
        f" · network: {nfam} family · {ncom} communities · region='{net.get('region_language', '')}'")
    return {"current_role": data.get("current_role", "") if isinstance(data.get("current_role"), str) else "",
            "employers": [e.get("name") for e in (data.get("employers") or []) if isinstance(e, dict)],
            "colleague_names": colleagues, "summary": data.get("summary", "") if isinstance(data.get("summary"), str) else "",
            "network_conclusion": net.get("conclusion", "") if isinstance(net.get("conclusion"), str) else "",
            "network_family": [f.get("name") for f in (net.get("family") or []) if isinstance(f, dict) and f.get("name")]}


# ── PIVOT LOOP — 2nd targeted collection round on DISCOVERED selectors (audit finding B1) ──────
def stage_pivot(run, subj, log, config=None):
    """Second round: re-query Google on the strongest DISCOVERED selectors (employers, schools, emails) so
    LLM/web facts earn an INDEPENDENT corroborating source. An entity named alongside the subject on ≥2
    distinct domains is promoted to VERIFIED. This is what turns 'reported' facts into cross-confirmed ones."""
    if (config or {}).get("no_pivot"):
        return {}
    name = subj["name"]; first = name.split()[0].lower() if name.split() else ""
    sel, seen = [], set()
    for f in run.facts:
        fld = f["field"]
        if fld.startswith("llm_employer:"): kind, val = "employer", fld.split(":", 1)[1]
        elif fld.startswith("llm_education:"): kind, val = "education", fld.split(":", 1)[1]
        elif fld.startswith("commit_email:"): kind, val = "email", fld.split(":", 1)[1]
        else: continue
        val = (val or "").strip()
        if val and len(val) > 2 and (kind, val.lower()) not in seen:
            seen.add((kind, val.lower())); sel.append((kind, val))
    sel = sel[:6]
    if not sel:
        run.unavailable("pivot", "no_new_selectors_to_pivot_on"); return {}
    log(f"PIVOT round: re-querying {len(sel)} discovered selector(s): {[s[1] for s in sel]}")
    try:
        from playwright.sync_api import sync_playwright
    except Exception as e:
        run.unavailable("pivot", f"playwright_missing:{type(e).__name__}"); return {}
    try:
        with sync_playwright() as p:
            b = p.chromium.launch(headless=True, args=["--no-sandbox", "--disable-gpu", "--disable-blink-features=AutomationControlled"])
            ctx = b.new_context(user_agent=UA, locale="en-US", viewport={"width": 1366, "height": 900})
            ctx.add_init_script("Object.defineProperty(navigator,'webdriver',{get:()=>undefined})")
            page = ctx.new_page()
            for kind, val in sel:
                q = f'"{name}" "{val}"'
                hits = _serp(page, "google", q, 12, run) or _serp(page, "bing", q, 12, run)
                log(f"pivot dork: {q!r} → {len(hits)} results")
                for h in hits:
                    blob = f"{h['title']} {h['snippet']} {h['url']}".lower()
                    both = first in blob and val.lower() in blob
                    host = re.sub(r"^https?://(www\.)?", "", h["url"]).split("/")[0]
                    run.fact(f"pivot_result:{host}", f"[{kind}={val}] {h['title']} — {h['url']} :: {h['snippet'][:110]}",
                             tier=REPORTED if both else INFERRED, source_url=h["url"], signals=["bio_match"] if both else [])
                page.wait_for_timeout(900)
            ctx.close(); b.close()
    except Exception as e:
        run.unavailable("pivot", f"error:{type(e).__name__}:{str(e)[:60]}")
    corr = 0                                   # entity named alongside the subject on ≥2 DISTINCT domains → VERIFIED
    for kind, val in sel:
        if kind == "email":
            continue
        domains = set()
        for f in run.facts:
            fl, fv = f["field"], str(f["value"]).lower()
            if fl.startswith(("pivot_result:", "web_result:", "firm_page:", "web_content:")) and val.lower() in fv and first in fv:
                domains.add(fl.split(":", 1)[1].split("/")[0])
        if len(domains) >= 2:
            run.fact(f"corroborated_{kind}:{val}", f"{val} — independently confirmed by {len(domains)} sources: {sorted(domains)[:5]}",
                     tier=VERIFIED, signals=["bio_match", "cross_web"])
            corr += 1; log(f"  ✓ CORROBORATED {kind}={val} across {len(domains)} independent sources → VERIFIED")
    log(f"pivot: {len(sel)} selectors re-queried · {corr} entities corroborated to VERIFIED")
    return {"selectors": len(sel), "corroborated": corr}


# ── the parsed SUMMARY — synthesize the merged graph into a human narrative ───────────────────
def build_summary(run, subj, associates="__use_run__"):
    accts, facts, edges = run.accounts, run.facts, run.edges
    assocs = (getattr(run, "associates", []) if associates == "__use_run__" else (associates or []))
    def ver(x): return x["tier"] == VERIFIED
    rank = {VERIFIED: 0, REPORTED: 1, INFERRED: 2, "boundary": 3}
    def _valid(a):                        # drop junk like "https://Phone" (a non-host parse artifact)
        u = a.get("url") or ""
        if u.startswith("mailto:"): return True
        if u.startswith("http"):
            host = u.split("//", 1)[-1].split("/", 1)[0]
            return "." in host
        return False
    best = {}
    for a in accts:
        if not _valid(a): continue
        k = f"{a['platform'].lower()}:{(a.get('handle') or a['url']).lower().rstrip('/')}"
        if k not in best or rank.get(a["tier"], 9) < rank.get(best[k]["tier"], 9):
            best[k] = a                   # keep the HIGHEST-tier record per identity (verified wins the collision)
    uniq = sorted(best.values(), key=lambda a: rank.get(a["tier"], 9))
    vaccts = [a for a in uniq if ver(a)]
    inferred = [f for f in facts if f["field"].startswith("inferred_")]
    emails = [f for f in facts if f["field"].startswith("commit_email")]
    m = run.metrics()
    struct = {
        "subject": subj["name"], "headline": "", "verified_accounts": [], "recovered_emails": [],
        "smart_inferences": [], "network_edges": [], "reported": [], "not_available": [],
        "associates": [], "graph": None, "metrics": m,
    }
    L = [f"# {subj['name']} — parsed intelligence summary", ""]
    hl = (f"**{len(vaccts)} VERIFIED account(s)** across {len(set(a['platform'] for a in vaccts))} platforms · "
          f"{len(uniq)} total kept · {len([e for e in edges if ver(e)])}/{len(edges)} interaction edges verified · "
          f"{len(inferred)} smart inference(s) · {m['unavailable']} unavailable · ${m['cost_usd']} · {m['wall_time_s']}s")
    struct["headline"] = hl.replace("**", "")
    L += [hl, ""]

    L.append("## ✅ Confirmed identity (VERIFIED — earned ≥2 signals or one strong)")
    if vaccts:
        for a in vaccts:
            L.append(f"- **{a['platform']}** — {a['url']}  ·  signals: {', '.join(a['corroboration']) or '—'}")
            struct["verified_accounts"].append({"platform": a["platform"], "url": a["url"], "signals": a["corroboration"]})
    else:
        L.append("- _(none reached the VERIFIED bar this run)_")
    if emails:
        L.append("")
        for f in emails:
            L.append(f"- 🔑 **private email**: `{f['field'].split(':',1)[-1]}` — {f['value']} _(recovered from commit history; cross_commit)_")
            struct["recovered_emails"].append(f["field"].split(":", 1)[-1])

    L += ["", "## 🧠 Smart inferences (the layer you liked — venue/entity → identity)"]
    if inferred:
        for f in inferred:
            badge = {"verified": "✅ corroborated", "reported": "• single-source", "inferred": "· weak/generic"}.get(f["tier"], f["tier"])
            kind = f["field"].replace("inferred_", "")
            L.append(f"- **{kind}**: {f['value']}  — _{badge}_")
            struct["smart_inferences"].append({"kind": kind, "value": f["value"], "tier": f["tier"]})
    else:
        L.append("- _(no gazetteer/venue entities matched the collected text)_")

    # AI-parsed structured intelligence (gpt-5-mini over all collected text)
    llm_summary = next((f["value"] for f in facts if f["field"] == "llm_summary"), None)
    llm_role = next((f["value"] for f in facts if f["field"] == "llm_current_role"), None)
    llm_proj = next((f["value"] for f in facts if f["field"] == "llm_projects"), None)
    llm_emp = [f["value"] for f in facts if f["field"].startswith("llm_employer:")]
    llm_edu = [f["value"] for f in facts if f["field"].startswith("llm_education:")]
    if llm_summary or llm_emp or llm_edu:
        L += ["", "## 🤖 AI-parsed intelligence (gpt-5-mini over the collected text)"]
        if llm_summary: L.append(f"- **summary**: {llm_summary}")
        if llm_role: L.append(f"- **current role**: {llm_role}")
        for v in llm_emp: L.append(f"- **employer**: {v}")
        for v in llm_edu: L.append(f"- **education**: {v}")
        if llm_proj: L.append(f"- **projects**: {llm_proj}")
        struct["ai_parsed"] = {"summary": llm_summary, "current_role": llm_role, "employers": llm_emp, "education": llm_edu}

    # AI-drawn NETWORK conclusions (from the mutual/community/family NAMES — kept as inferences)
    net_conc = next((f["value"] for f in facts if f["field"] == "llm_network_conclusion"), None)
    net_region = next((f["value"] for f in facts if f["field"] == "llm_network_region_language"), None)
    net_ties = next((f["value"] for f in facts if f["field"] == "llm_network_close_ties"), None)
    net_fam = [(f["field"].split(":", 1)[-1], f["value"]) for f in facts if f["field"].startswith("llm_network_family:")]
    net_com = [(f["field"].split(":", 1)[-1], f["value"]) for f in facts if f["field"].startswith("llm_network_community:")]
    if net_conc or net_fam or net_com or net_region:
        L += ["", "## 🧩 AI network conclusions (drawn from the mutual/community NAMES — inferences, not verified)"]
        if net_conc: L.append(f"- **conclusion**: {net_conc}")
        if net_region: L.append(f"- **region / language read**: {net_region}")
        if net_ties: L.append(f"- **closest ties**: {net_ties}")
        for name, rel in net_fam: L.append(f"- **likely family**: {name} — _{rel}_")
        for label, members in net_com: L.append(f"- **community · {label}**: {members}")
        struct["network_conclusions"] = {"conclusion": net_conc, "region_language": net_region, "close_ties": net_ties,
                                         "family": [{"name": n, "relation": r} for n, r in net_fam],
                                         "communities": [{"label": l, "members": mm} for l, mm in net_com]}

    vedges = [e for e in edges if ver(e)] + [e for e in edges if not ver(e)]
    L += ["", f"## 🕸️ Interaction network ({len(edges)} edges — mentions/replies/co-contribution only)"]
    for e in vedges[:25]:
        L.append(f"- **{e['edge_type']}** {e['other']} [{e['tier']}] — {e['evidence'][:110]}")
        struct["network_edges"].append({"other": e["other"], "type": e["edge_type"], "tier": e["tier"]})
    if not edges: L.append("- _(no interaction edges this run)_")

    rep = [a for a in uniq if not ver(a)]
    L += ["", f"## 📌 Reported / kept-not-verified ({len(rep)} — namesake risk, corroborate before trusting)"]
    for a in rep[:20]:
        L.append(f"- {a['platform']} — {a['url']} ({a['tier']})")
        struct["reported"].append({"platform": a["platform"], "url": a["url"], "tier": a["tier"]})
    if len(rep) > 20: L.append(f"- …and {len(rep)-20} more (see profile.json)")

    L += ["", f"## 🚫 Not available / blocked ({m['unavailable']} — absence is surfaced, never silent)"]
    for u in run.unavailables[:20]:
        L.append(f"- {u['what']} — `{u['reason']}`")
        struct["not_available"].append(u)

    if assocs:
        L += ["", f"## 🌳 Associate graph — depth-1 recursion ({len(assocs)} expanded · 🟢 = report exists)"]
        for a in assocs:
            nm = a.get("name") or a.get("login") or "?"
            if a.get("error"):
                L.append(f"- ⚪ **{nm}** _(via {a.get('via')})_ — sub-scan error: `{a['error']}`"); continue
            ring = "🟢" if a.get("report_exists") else "⚪"
            L.append(f"- {ring} **{nm}** _(via {a.get('via')}, {a.get('via_tier')})_ — "
                     f"{a.get('verified_accounts', 0)} verified / {a.get('accounts_kept', 0)} kept"
                     + (f" · co-committed: {', '.join(a.get('repos', [])[:2])}" if a.get("repos") else ""))
            sel = " ".join(x for x in [("@" + a["login"]) if a.get("login") else "", a.get("email") or ""] if x).strip()
            if sel: L.append(f"    - selectors: {sel}")
            for t in a.get("top", [])[:3]:
                L.append(f"    - ✅ {t['platform']}: {t['url']}")
            for inf in a.get("inferences", [])[:3]:
                L.append(f"    - 🧠 {inf['kind']}: {inf['value']} ({inf['tier']})")
        struct["associates"] = assocs
    # bubble-graph nodes/edges (root + expanded associates); 🟢 report_exists ring is a first-class node flag
    root_id = _slug(subj["name"])
    nodes = [{"id": root_id, "label": subj["name"], "kind": "root", "verified": bool(vaccts),
              "report_exists": True, "expanded": True}]
    gedges = []
    for a in assocs:
        aid = _slug(a["name"])
        nodes.append({"id": aid, "label": a["name"], "kind": "associate", "verified": a.get("verified_accounts", 0) > 0,
                      "report_exists": a.get("report_exists", False), "expanded": True, "run_id": a.get("run_id")})
        gedges.append({"from": root_id, "to": aid, "type": a.get("via"), "tier": a.get("via_tier")})
    struct["graph"] = {"nodes": nodes, "edges": gedges}
    (run.dir / "graph.json").write_text(json.dumps(struct["graph"], indent=2))
    L += ["", "## 🔎 Method & provenance",
          f"- keep-all + corroboration gate (VERIFIED = ≥2 independent signals or one strong); {m['demotions']} badge demotion(s)",
          f"- every datum timestamped through obs.py; raw HTTP cassetted in `raw/`; run_id `{run.run_id}`",
          f"- egress `{run.manifest.get('egress_ip')}` · auth mode `{run.auth_mode}` · $0"]
    md = "\n".join(L)
    (run.dir / "summary.md").write_text(md)
    (run.dir / "summary.json").write_text(json.dumps(struct, indent=2))
    return md, struct


# ── the pipeline (depth-0; recursion is a documented follow-up) ───────────────────────────────
def normalize_subject(s):
    s = dict(s or {})
    if not (s.get("name") or "").strip():   # missing/blank/whitespace-only -> Unknown (setdefault won't fire for "   ")
        s["name"] = "Unknown"
    s.setdefault("key", re.sub(r"[^a-z0-9]+", "_", s["name"].lower()).strip("_") or "subject")
    for k, d in (("handles", {}), ("emails", []), ("phones", []), ("hints", {}), ("handle_guesses", [])):
        s.setdefault(k, d)
    # A caller-supplied `seed` handle IS an assertion that the account is the subject's → treat it as a
    # CONFIRMED handle (unlocks the authenticated tiers, which never guess a first-name account otherwise).
    seed = s.pop("seed", None)
    if isinstance(seed, dict):
        for k, v in seed.items():
            if v and not s["handles"].get(k):
                s["handles"][k] = v
    s["hints"].setdefault("firm", []); s["hints"].setdefault("geo", [])
    return s


def _handle_from_url(plat, url):
    """Extract a platform handle from a discovered profile URL. HOST-ANCHORED (not substring) so
    netflix.com / mailbox.com never mis-classify as x.com and feed a stranger's handle to an auth tier."""
    u = (url or "").split("?")[0].split("#")[0].rstrip("/")
    host = re.sub(r"^https?://", "", u).split("/")[0].lower()
    host = host[4:] if host.startswith("www.") else host
    m = None
    if plat == "linkedin" and (host == "linkedin.com" or host.endswith(".linkedin.com")):
        m = re.search(r"/in/([A-Za-z0-9%\-]{2,60})$", u)
    elif plat == "instagram" and (host == "instagram.com" or host.endswith(".instagram.com")):
        m = re.search(r"/([A-Za-z0-9_.]{2,40})$", u)
    elif plat in ("twitter", "x") and (host in ("twitter.com", "x.com") or host.endswith((".twitter.com", ".x.com"))):
        m = re.search(r"/([A-Za-z0-9_]{2,20})$", u)
    h = m.group(1) if m else None
    if h and h.lower() in ("in", "home", "login", "explore", "p", "reel", "reels", "posts", "company", "school", "tv", "stories", "hashtag"):
        return None
    return h


def _associates_from_edges(run, cap, exclude=None):
    """Social frontier: the subject's INTERACTION partners (mentions/replies/reposts from IG/X/LinkedIn),
    verified first. These are the associates GitHub mining misses (e.g. people he tags on Instagram)."""
    seen = set(x for x in (exclude or set()) if x)
    out = []
    order = [e for e in run.edges if e["tier"] == VERIFIED] + [e for e in run.edges if e["tier"] != VERIFIED]
    for e in order:
        other = (e.get("other") or "").strip()
        if not other or other.lower() in seen:
            continue
        seen.add(other.lower())
        tok = other if re.fullmatch(r"[A-Za-z0-9_.-]{2,39}", other) else None
        out.append({"name": other, "handle": tok, "login": (tok if tok and "." not in tok else None),
                    "via": e["edge_type"], "via_tier": e["tier"]})
        if len(out) >= cap:
            break
    return out


def mine_associates(run, subj, log, subj_logins, cap):
    """STRONG-selector associate discovery: read the subject's repo COMMITS (GitHub API) so each
    collaborator comes with their real github LOGIN + commit EMAIL (not just a namesake-prone display
    name). Aggregated by login, ranked by commit count. This is what makes depth-1 associates VERIFY."""
    first = (subj["name"].split() or [""])[0].lower()
    mine = {h.lower() for h in subj_logins if h}
    BOTS = {"web-flow", "actions-user", "github-actions", "dependabot", "dependabot[bot]"}
    agg = {}
    for login in list(dict.fromkeys([h for h in subj_logins if h]))[:2]:
        repos = _gh_json(run.http("get", f"{scan.GH}/users/{login}/repos?per_page=100&sort=pushed", headers=GH_HDR)) or []
        for rp in [r for r in repos if not r.get("fork")][:8]:
            commits = _gh_json(run.http("get", f"{scan.GH}/repos/{login}/{rp['name']}/commits?per_page=100", headers=GH_HDR)) or []
            for c in commits:
                gh_login = ((c.get("author") or {}) or {}).get("login")
                cm = (c.get("commit") or {}).get("author") or {}
                nm, em = (cm.get("name") or "").strip(), (cm.get("email") or "").strip().lower()
                if not gh_login and em:                    # recover login from a github noreply email
                    mnr = re.match(r"(?:\d+\+)?([A-Za-z0-9-]+)@users\.noreply\.github\.com", em)
                    if mnr: gh_login = mnr.group(1)
                if gh_login and gh_login.lower() in mine: continue                  # the subject
                if gh_login and (gh_login.lower() in BOTS or gh_login.endswith("[bot]")): continue
                if first and (first in (em.split("@")[0] if em else "") or first in nm.lower()): continue  # subject alias
                key = (gh_login or em or nm).lower()
                if not key: continue
                a = agg.setdefault(key, {"login": gh_login, "name": nm, "email": None, "repos": set(), "commits": 0})
                a["commits"] += 1; a["repos"].add(f"{login}/{rp['name']}")
                if not a.get("name") and nm: a["name"] = nm
                if not a.get("login") and gh_login: a["login"] = gh_login
                if not a.get("email") and em and "noreply" not in em: a["email"] = em
    ranked = sorted(agg.values(), key=lambda a: -a["commits"])[:cap]
    for a in ranked:
        a["via"], a["via_tier"] = "co_contributor", VERIFIED
        a["name"] = a.get("name") or a.get("login") or a.get("email")
        a["repos"] = sorted(a["repos"])
        log(f"  assoc candidate: login={a.get('login') or '—'} email={a.get('email') or '—'} commits={a['commits']} repos={len(a['repos'])}")
    return ranked


def run_associate_subscan(assoc, parent_key, log_parent):
    """Depth-1 sub-scan of ONE associate → its own child run + promotable report. Uses STRONG selectors:
    the associate's github account VERIFIES by cross_commit (they co-committed with the subject); their
    commit email drives gravatar (email_verified) + holehe; their real profile drives corroborated inference."""
    name = assoc.get("name") or assoc.get("login") or assoc.get("email") or "unknown"
    login, email = assoc.get("login"), assoc.get("email")
    sub = normalize_subject({"name": name, "key": f"{parent_key}__{_slug(name)}",
                             "handles": {"github": login} if login else {}, "emails": [email] if email else []})
    try:
        with ExperimentRun("assoc_scan", "B_SURFACE", sub["key"], auth_mode="anonymous") as crun:
            clog = scan.Log(crun)
            clog(f"ASSOC SUBSCAN · {name} · login={login} email={email} · co-committed w/ {parent_key} in {assoc.get('repos', [])[:2]}")
            # 1) the associate's GitHub — VERIFIED by cross_commit (they demonstrably co-committed with the subject)
            if login:
                with crun.span("assoc_github"):
                    j = _gh_json(crun.http("get", f"{scan.GH}/users/{login}", headers=GH_HDR))
                    if j:
                        crun.account("github", j.get("html_url") or f"https://github.com/{login}", handle=login,
                                     tier=VERIFIED, corroboration=["cross_commit", "id_match"], source_category="dev")
                        for fld in ("name", "company", "location", "blog", "bio", "email"):
                            if j.get(fld): crun.fact(f"github_{fld}", j[fld], source_url=j.get("html_url"), tier=REPORTED, signals=["bio_match"])
                        if j.get("email") and not email: email = j["email"].lower(); sub["emails"].append(email)
                    else:
                        crun.unavailable(f"github_user:{login}", "not_200")
            # 2) commit email → gravatar (email_verified STRONG) + holehe footprint + employer-domain hint
            if email:
                try:
                    with crun.span("assoc_gravatar"): scan.tier_gravatar(crun, sub, clog, {email})
                except Exception as e: crun.unavailable("assoc_gravatar", f"error:{type(e).__name__}")
                try:
                    with crun.span("assoc_holehe"): scan.tier_holehe(crun, sub, clog, {email})
                except Exception as e: crun.unavailable("assoc_holehe", f"error:{type(e).__name__}")
                dom = email.split("@")[-1]
                if dom and not any(p in dom for p in ("gmail", "outlook", "hotmail", "yahoo", "proton", "icloud", "noreply", "live.")):
                    crun.fact("email_domain_employer_hint", dom, tier=REPORTED, signals=["bio_match"])
            # 3) niche probes — the confirmed github login, or the social handle (an IG/X mention target)
            probe = login or assoc.get("handle")
            if probe:
                try:
                    with crun.span("assoc_niche"): scan.tier_niche(crun, sub, clog, [probe])
                except Exception as e: crun.unavailable("assoc_niche", f"error:{type(e).__name__}")
            # 4) bare-NAME associate (firm colleague / mention with no handle) → github name-search + niche variants
            if not login and not assoc.get("handle"):
                try:
                    with crun.span("assoc_namesearch"):
                        gs = scan.tier_github(crun, sub, clog) or set()
                        scan.tier_niche(crun, sub, clog, list(gs) + scan.handle_variants(name)[:3])
                except Exception as e: crun.unavailable("assoc_namesearch", f"error:{type(e).__name__}")
            stage_infer(crun, sub, clog)
            scan.emit_profile(crun, sub, clog)
            _md, struct = build_summary(crun, sub, associates=[])
            mm = crun.metrics()
        return {"name": name, "login": login, "email": email, "via": assoc.get("via", "co_contributor"),
                "via_tier": assoc.get("via_tier", VERIFIED), "run_id": crun.run_id, "repos": assoc.get("repos", [])[:3],
                "verified_accounts": mm["accounts_verified"], "accounts_kept": mm["accounts_total"], "facts": mm["facts"],
                "headline": struct["headline"], "report_exists": True,
                "top": struct["verified_accounts"][:5], "inferences": struct["smart_inferences"]}
    except Exception as e:
        return {"name": name, "login": login, "email": email, "via": assoc.get("via", "co_contributor"),
                "error": f"{type(e).__name__}:{str(e)[:80]}", "report_exists": False, "verified_accounts": 0}


def run_pipeline(run, subject, config, sessions, job):
    log = scan.Log(run)
    subj = normalize_subject(subject)
    log(f"DEEP-SCAN START · subject='{subj['name']}' · key={subj['key']} · layers={config.get('layers')} · run_id={run.run_id}")
    emails = set(subj.get("emails", []))
    base = [v for v in subj.get("handles", {}).values() if v] + list(subj.get("handle_guesses", []))
    handles = scan.handle_variants(subj["name"], seeds=base)
    log(f"handle variants ({len(handles)}): {handles[:12]}")

    SKIP = set(x.lower() for x in config.get("skip", []))     # e.g. ["maigret","niche","search"] for a fast test
    def phase(name, fn):
        if name in SKIP:
            run.unavailable(f"tier:{name}", "skipped_by_config"); log(f"tier {name} skipped (config.skip)"); return None
        _job_set(job, phase=name)
        try:
            with run.span(name): return fn()
        except Exception as e:
            run.unavailable(f"tier:{name}", f"error:{type(e).__name__}:{str(e)[:80]}")
            log(f"tier {name} FAILED (kept going): {type(e).__name__}: {e}")
            return None

    def _promote_web_handles():
        # cold-subject: feed web/search-discovered profile handles into the authenticated tiers (so they read the
        # RIGHT profile). Runs after BOTH web_research AND search — either can be the one that surfaces the handle
        # (subject's `example_user` comes from the search tier's DDG pass, not web_research's name-gate).
        for a in list(run.accounts):
            plat = a.get("platform"); key = {"x": "twitter"}.get(plat, plat)
            if plat in ("linkedin", "instagram", "twitter", "x") and not (subj.get("handles") or {}).get(key):
                h = _handle_from_url(plat, a.get("url"))
                if h:
                    subj.setdefault("handles", {})[key] = h
                    log(f"discovered handle {key}={h} (from web) → authenticated tier will read it")

    web = phase("web_research", lambda: tier_web_research(run, subj, log, config)) or {}   # FIRST: dork + crawl + doc-extract
    _promote_web_handles()
    phase("search", lambda: scan.tier_search(run, subj, log))
    _promote_web_handles()   # search is a primary handle-discovery tier → promote its finds too, before the auth tiers
    gh = phase("github", lambda: scan.tier_github(run, subj, log)) or set()
    handles = list(dict.fromkeys(list(gh) + handles))
    got = phase("gitmine", lambda: scan.tier_gitmine(run, subj, log, gh))
    if got: emails |= got
    phase("holehe", lambda: scan.tier_holehe(run, subj, log, emails))
    phase("ignorant", lambda: scan.tier_ignorant(run, subj, log, subj.get("phones", [])))
    phase("maigret", lambda: scan.tier_maigret(run, subj, log, handles))
    phase("niche", lambda: scan.tier_niche(run, subj, log, handles))
    phase("gravatar", lambda: scan.tier_gravatar(run, subj, log, emails))
    phase("structured_apis", lambda: tier_structured_apis(run, subj, log, config))  # $0 no-auth structured sources

    # AUTHENTICATED tiers — run EVERY session provided (max information retrieval across all platforms)
    AUTH_TIERS = [("instagram", tier_ig_auth), ("linkedin", tier_linkedin_auth),
                  ("x", tier_x_auth), ("twitter", tier_x_auth), ("threads", tier_ig_auth)]
    ran_auth, ran_fns, ig_out = [], set(), {}
    for plat, tier_fn in AUTH_TIERS:
        ck = sessions.get(plat)
        if not ck or plat in SKIP or f"{plat}_auth" in SKIP or tier_fn in ran_fns:
            continue
        _job_set(job, phase=f"{plat}_auth")
        try:
            r = tier_fn(run, subj, log, ck, None, config); ran_auth.append(plat); ran_fns.add(tier_fn)
            if plat in ("instagram", "threads") and isinstance(r, dict): ig_out = r
            log(f"{plat}_auth: {({k: v for k, v in r.items() if k != 'mutuals'} if isinstance(r, dict) else r)}")
        except Exception as e:
            run.unavailable(plat, f"error:{type(e).__name__}:{str(e)[:70]}")
    if not ran_auth:
        run.unavailable("authenticated_tiers", "no_sessions (instagram/linkedin/x sessions unlock max retrieval)")

    llm = phase("llm_parse", lambda: stage_llm_parse(run, subj, log, config)) or {}   # AI-parse text → structured (never crashes the run)
    phase("pivot", lambda: stage_pivot(run, subj, log, config))   # 2nd round: re-query discovered selectors → corroborate
    _job_set(job, phase="infer")
    stage_infer(run, subj, log)                 # the Jumeirah-style geo/entity corroboration

    depth = int(config.get("depth", 0) or 0)    # DEPTH-1 associate recursion (the person-graph primitive)
    run.associates = []
    if depth >= 1:
        cap = int(config.get("max_associates", 12))
        _job_set(job, phase="associates:mining")
        known_gh = (subj.get("handles") or {}).get("github")            # mine ONLY the CONFIRMED account's repos
        subj_logins = [known_gh] if known_gh else list(gh)[:1]          # (a namesake's repos = wrong collaborators)
        gh_assoc = mine_associates(run, subj, log, subj_logins, cap)     # GitHub co-contributors (strong: login+email)
        # MERGE social (IG/X mentions) + firm colleagues (from the company-site crawl, e.g. tenra.ai) — NOT just GitHub
        social = _associates_from_edges(run, cap, exclude={(a.get("name") or "").lower() for a in gh_assoc} |
                                        {(a.get("login") or "").lower() for a in gh_assoc})
        seen_names = {(a.get("name") or "").lower() for a in gh_assoc + social}
        seen_handles = {(a.get("handle") or "").lower() for a in gh_assoc + social}
        # MUTUAL-FOLLOW inner circle FIRST — ranked by mutuality (the real ties), not one-way follows/mentions
        mutual_assoc = []
        for mu in (ig_out.get("mutuals") or []):
            uname, fn = (mu.get("u") or ""), (mu.get("fn") or mu.get("u") or "")
            if not uname or fn.lower() in seen_names or uname.lower() in seen_handles:
                continue
            mutual_assoc.append({"name": fn, "handle": uname, "login": None, "via": "mutual_follow", "via_tier": REPORTED})
        colleague_src = list(dict.fromkeys((web.get("colleague_names") or []) + (llm.get("colleague_names") or [])))
        firm_colleagues = [{"name": c, "handle": None, "login": None, "via": "colleague", "via_tier": REPORTED}
                           for c in colleague_src if c.lower() not in seen_names][:cap]
        frontier = (mutual_assoc + gh_assoc + social + firm_colleagues)[:cap]   # mutuals FIRST (real inner circle)
        log(f"DEPTH-{depth} recursion → {len(mutual_assoc)} mutual + {len(gh_assoc)} github + {len(social)} social + "
            f"{len(firm_colleagues)} firm-colleague [cap {cap}]: {[a.get('login') or a.get('name') for a in frontier]}")
        for a in frontier:
            aname = a.get("login") or a.get("name")
            _job_set(job, phase=f"assoc:{aname}")
            res = run_associate_subscan(a, subj["key"], log)
            run.associates.append(res)
            log(f"  ↳ {aname}: {'✓report' if res.get('report_exists') else '✗'} · "
                f"{res.get('verified_accounts', 0)} verified · {res.get('headline', res.get('error', ''))[:70]}")
        if depth >= 2:
            run.unavailable("recursion_depth", f"depth={depth}_capped_at_1 (deeper recursion is the next build)")
    scan.emit_profile(run, subj, log)
    _job_set(job, phase="summary")
    md, struct = build_summary(run, subj)
    _job_set(job, summary_headline=struct["headline"])
    log(f"DEEP-SCAN DONE · {run.metrics()['accounts_verified']} verified / {run.metrics()['facts']} facts / "
        f"{run.metrics()['interaction_edges']} edges / {run.metrics()['unavailable']} unavail / {run.metrics()['wall_time_s']}s")


def execute(run, subject, config, sessions, job):
    try:
        run_pipeline(run, subject, config, sessions, job)
        _job_set(job, status="done")
    except Exception as e:
        run.event("run_error", data={"error": repr(e)}, level="error")
        _job_set(job, status="error", error=repr(e))
    finally:
        _job_set(job, metrics=run.metrics())
        run.finish()
        for f in (run._events, run._spans, run._reqs):
            try: f.close()
            except Exception: pass


# ── session resolution (request tokens win; fall back to operator's consented .secrets) ────────
def resolve_sessions(sessions):
    out, notes = {}, []
    secrets = {}
    if SECRETS.exists():
        try: secrets = {k: v for k, v in json.loads(SECRETS.read_text()).items() if isinstance(v, dict)}
        except Exception: secrets = {}
    for sess in sessions or []:
        plat = (sess.get("platform") or "").lower()
        ck = dict(sess.get("cookies") or {})
        raw = sess.get("raw_cookie_header") or ""
        for kv in raw.split(";"):
            if "=" in kv:
                k, v = kv.split("=", 1); ck[k.strip()] = v.strip()
        alias = {"x": "twitter", "twitter": "x"}.get(plat)   # .secrets stores X under "twitter"
        if not ck and plat in secrets:                       # explicit opt-in to the stored consented session
            ck = secrets[plat]; notes.append(f"{plat}:from_secrets")
        elif not ck and alias and alias in secrets:
            ck = secrets[alias]; notes.append(f"{plat}:from_secrets({alias})")
        out[plat] = ck
    # if caller passed NO sessions at all, use ALL the operator's consented .secrets sessions (max retrieval)
    if not sessions:
        for plat in ("instagram", "linkedin", "twitter"):
            if plat in secrets:
                out[plat] = secrets[plat]; notes.append(f"{plat}:from_secrets(default)")
    return out, notes


def validate_sessions(sessions):
    errs = []
    for sess in sessions or []:
        plat = (sess.get("platform") or "").lower()
        mode = sess.get("auth_mode", "cookie_inject")
        ck = dict(sess.get("cookies") or {})
        raw = sess.get("raw_cookie_header") or ""
        names = set(ck) | {kv.split("=", 1)[0].strip() for kv in raw.split(";") if "=" in kv}
        if plat in INJECT_FORBIDDEN and mode == "cookie_inject":
            errs.append({"platform": plat, "error": "auth_mode_forbidden", "use": ["cdp_attach", "manual_login"],
                         "reason": "injecting li_at into a fresh browser rotates it and logs you out"})
        req = REQUIRED.get(plat, [])
        # allow empty cookies (=> fall back to consented .secrets); only validate if the caller provided some
        if names and req and not set(req) <= names and not (SECRETS.exists()):
            errs.append({"platform": plat, "error": "missing_cookie", "missing": [c for c in req if c not in names]})
    return errs


# ── HTTP ──────────────────────────────────────────────────────────────────────────────────────
class Handler(BaseHTTPRequestHandler):
    def _send(self, code, obj, ctype="application/json"):
        body = obj.encode() if isinstance(obj, str) else json.dumps(obj, indent=2).encode()
        self.send_response(code); self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)

    def log_message(self, *a): pass   # quiet default logging

    def _authed(self) -> bool:
        """A12: True if no token is configured (dev-open) OR the request carries the right bearer.
        Constant-time compare so a wrong token can't be timed out char-by-char."""
        if not API_TOKEN:
            return True
        return hmac.compare_digest(self.headers.get("Authorization", ""), f"Bearer {API_TOKEN}")

    def _job_view(self, sid, full=False):
        with JOBS_LOCK: job = dict(JOBS.get(sid, {}))
        rd = ROOT / "runs" / sid
        if not job and not rd.exists(): return None
        view = {"scan_id": sid, "status": job.get("status", "unknown"), "phase": job.get("phase"),
                "headline": job.get("summary_headline"), "run_dir": str(rd), "metrics": job.get("metrics")}
        if full and (rd / "summary.md").exists():
            view["summary_markdown"] = (rd / "summary.md").read_text()
            view["summary"] = json.loads((rd / "summary.json").read_text()) if (rd / "summary.json").exists() else None
            view["profile"] = json.loads((rd / "profile.json").read_text()) if (rd / "profile.json").exists() else None
            view["graph"] = json.loads((rd / "graph.json").read_text()) if (rd / "graph.json").exists() else None
        return view

    def do_GET(self):
        path = self.path.split("?")[0].rstrip("/")
        if path in ("", "/healthz"):
            av = []
            # A12: don't disclose the operator's stored-session inventory to UNauthenticated callers when auth is on
            if SECRETS.exists() and (not API_TOKEN or self._authed()):
                try: av = [k for k, v in json.loads(SECRETS.read_text()).items() if isinstance(v, dict)]
                except Exception: av = []
            return self._send(200, {"ok": True, "service": "deep-scan-api", "port": PORT,
                                    "sessions_available_from_secrets": av, "endpoints": [
                                        "POST /deep-scan", "GET /deep-scan/{id}", "GET /deep-scan/{id}/events",
                                        "GET /deep-scan/{id}/profile", "GET /sessions/schema", "POST /verify"]})
        if path == "/sessions/schema":
            return self._send(200, SESSIONS_SCHEMA)
        m = re.match(r"^/deep-scan/([^/]+)(/events|/profile|/graph)?$", path)
        if m:
            if not self._authed():                        # scan reads expose subject PII — gate them
                return self._send(401, {"error": "unauthorized", "hint": "set Authorization: Bearer <API_TOKEN>"})
            sid, sub = m.group(1), m.group(2)
            if sub == "/events":
                logf = ROOT / "runs" / sid / "run.log"
                return self._send(200, logf.read_text() if logf.exists() else "(no log yet)", "text/plain")
            if sub == "/graph":
                gp = ROOT / "runs" / sid / "graph.json"
                return self._send(200 if gp.exists() else 404,
                                  json.loads(gp.read_text()) if gp.exists() else {"error": "no graph yet"})
            view = self._job_view(sid, full=True)
            return self._send(200 if view else 404, view or {"error": "unknown scan_id"})
        return self._send(404, {"error": "not_found", "path": path})

    def do_POST(self):
        if not self._authed():                            # A12: reject BEFORE reading/parsing the body (no pre-auth read)
            return self._send(401, {"error": "unauthorized", "hint": "set Authorization: Bearer <API_TOKEN>"})
        try:
            n = int(self.headers.get("Content-Length", 0))
        except Exception:
            n = 0
        if n > MAX_BODY:
            return self._send(413, {"error": "payload_too_large"})
        try:
            body = json.loads(self.rfile.read(n) or b"{}")
        except Exception as e:
            return self._send(400, {"error": "bad_json", "detail": str(e)})
        path = self.path.split("?")[0].rstrip("/")
        if path == "/deep-scan":
            return self._start_scan(body)
        if path == "/verify":
            return self._verify(body)
        return self._send(404, {"error": "not_found", "path": path})

    def _start_scan(self, body):
        subject = body.get("subject") or {}
        config = body.get("config") or {}
        sessions = body.get("sessions") or []
        if not subject.get("name"):
            return self._send(422, {"error": "subject.name required"})
        errs = validate_sessions(sessions)
        if errs:
            return self._send(422, {"error": "session_validation_failed", "details": errs})
        resolved, notes = resolve_sessions(sessions)
        subj = normalize_subject(subject)
        layer = subject.get("layer", "C_BEHAVIORAL" if resolved.get("instagram") else "B_SURFACE")
        run = ExperimentRun("deep_scan", layer, subj["key"], config={"config": config, "subject_name": subj["name"]},
                            auth_mode="session" if resolved else "anonymous")
        skipset = set(x.lower() for x in config.get("skip", []))
        accepted = [t for t in ["web_research", "search", "github", "gitmine", "holehe", "ignorant", "maigret", "niche", "gravatar", "structured_apis"] if t not in skipset]
        for plat in sorted(resolved):                     # advertise EVERY authenticated tier that will run
            if resolved.get(plat) and f"{plat}_auth" not in skipset and plat not in skipset:
                accepted.append(f"{plat}_auth")
        accepted.append("infer")
        skipped = [{"tier": t, "reason": "skipped_by_config"} for t in sorted(skipset)]
        for plat in ("instagram", "linkedin", "twitter"):
            if not resolved.get(plat):
                skipped.append({"platform": plat, "reason": "no_session"})
        job = {"status": "running", "phase": "starting", "run_dir": str(run.dir), "session_notes": notes}
        with JOBS_LOCK: JOBS[run.run_id] = job
        threading.Thread(target=execute, args=(run, subject, config, resolved, job), daemon=True).start()
        return self._send(202, {"scan_id": run.run_id, "run_dir": str(run.dir), "accepted_tiers": accepted,
                                "skipped_tiers": skipped, "session_notes": notes,
                                "poll": f"GET /deep-scan/{run.run_id}/profile"})

    def _verify(self, body):
        """Consent-seed cross-verify — openly-available verifiers only, no session (spec §6 /verify)."""
        subj = normalize_subject(body.get("subject") or {})
        run = ExperimentRun("verify", "E_ALIAS_CORRELATION", subj["key"], auth_mode="consent_seed")
        log = scan.Log(run)
        GOV = {"aadhaar", "pan", "passport", "voter_id", "driving_license", "ssn"}
        for g in GOV & set(body.get("subject", {})):
            run.unavailable(f"gov_id:{g}", "no_lawful_public_source")
        try:
            with run.span("holehe"): scan.tier_holehe(run, subj, log, set(subj.get("emails", [])))
            with run.span("gravatar"): scan.tier_gravatar(run, subj, log, set(subj.get("emails", [])))
            with run.span("ignorant"): scan.tier_ignorant(run, subj, log, subj.get("phones", []))
            scan.emit_profile(run, subj, log)
            md, struct = build_summary(run, subj)
        finally:
            run.finish()
            for f in (run._events, run._spans, run._reqs):
                try: f.close()
                except Exception: pass
        return self._send(200, {"scan_id": run.run_id, "summary_markdown": md, "summary": struct})


def main():
    print(f"[{tsz()}] deep-scan API on http://127.0.0.1:{PORT}  (runs -> experiments/runs/)")
    if API_TOKEN:
        print(f"[{tsz()}] auth ENABLED — POST + scan-status reads require 'Authorization: Bearer <API_TOKEN>'")
    else:
        print(f"[{tsz()}] WARNING: API_TOKEN unset — auth disabled (dev only); any local process can drive live sessions")
    ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()


if __name__ == "__main__":
    main()
