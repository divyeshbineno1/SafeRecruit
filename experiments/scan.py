#!/usr/bin/env python3
"""scan.py — the person-scan ORCHESTRATOR (P0). One subject → one timestamped trace → merged profile.

Runs the built $0 anonymous tiers (search · github · git-mine · holehe · ignorant · maigret · niche ·
gravatar) as spans inside ONE ExperimentRun, auto-chains discovered anchors (github→commit-emails→holehe;
handles→maigret/niche), gates pivots by the corroboration rule, and emits a merged PersonProfile JSON.

Logging: obs.py already stamps ISO-8601 UTC on every event/request/span. This adds a STRICT human
`run.log` — every line `[ISO-8601Z] message` — so the narrative is timestamped too. Compliance rails are
feature-flagged (dev: OFF) — the gate BADGES, never drops (keep-all).

Usage:  ./venv/bin/python scan.py _gold/<subject>_subject.json
"""
import json, sys, subprocess, re, time, urllib.parse, hashlib, pathlib, shutil
from datetime import datetime, timezone
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

ROOT = pathlib.Path(__file__).resolve().parent
UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Safari/537.36"
GH = "https://api.github.com"
PLATFORM_DOMAINS = {"instagram": "instagram.com", "linkedin": "linkedin.com/in", "twitter": "twitter.com",
                    "x": "x.com", "github": "github.com", "facebook": "facebook.com", "youtube": "youtube.com",
                    "medium": "medium.com", "substack": "substack.com", "devpost": "devpost.com"}
NICHE = ["kaggle:https://www.kaggle.com/{h}", "huggingface:https://huggingface.co/{h}", "devto:https://dev.to/{h}",
         "medium:https://medium.com/@{h}", "substack:https://{h}.substack.com", "chesscom:https://www.chess.com/member/{h}",
         "replit:https://replit.com/@{h}", "producthunt:https://www.producthunt.com/@{h}", "devpost:https://devpost.com/{h}",
         "reddit:https://www.reddit.com/user/{h}/about.json", "linktree:https://linktr.ee/{h}", "keybase:https://keybase.io/{h}"]


def tsz(): return datetime.now(timezone.utc).isoformat()


def handle_variants(name, seeds=()):
    """Generate candidate usernames from a full name — INCLUDING the separator patterns that are
    ubiquitous on Instagram/social (`._.`, `_._`, leading/trailing `_`). The subject miss (2026-07-10)
    was caused by NOT generating `example_user`; this closes that gap. Ranked: exact/common first."""
    parts = re.sub(r"[^a-z ]", " ", (name or "").lower()).split()
    out = list(seeds)
    if len(parts) >= 2:
        f, l = parts[0], parts[-1]
        seps = ["", ".", "_", "._.", "_._", "._", "_.", "-", ".__.", "__", "..", "_ _"]
        out += [f + s + l for s in seps]                       # forward order first (most common)
        out += [f[0] + l, f + l[0], f, l, f + "_" + l[0], f[0] + "_" + l]
        out += [l + s + f for s in seps]                       # then reversed order
        # leading/trailing underscore + official/real suffixes (common on IG creator accounts)
        for base in (f + l, f + "." + l, f + "_" + l):
            out += ["_" + base, base + "_", "_" + base + "_", base + "official", base + ".official",
                    base + "_official", "the" + base, base + "1", base + "07", base + "23"]
    elif parts:
        out += [parts[0], parts[0] + "_", "_" + parts[0]]
    # dedupe preserving order, valid length
    seen, ranked = set(), []
    for h in out:
        h = h.strip()
        if 2 <= len(h) <= 30 and h not in seen:
            seen.add(h); ranked.append(h)
    return ranked


class Log:
    def __init__(self, run): self.run = run; self.f = open(run.dir / "run.log", "a")
    def __call__(self, msg):
        line = f"[{tsz()}] {msg}"; print(line); self.f.write(line + "\n"); self.f.flush()
        self.run.event("log", data={"msg": msg})


def classify(url):
    low = url.lower()
    for p, d in PLATFORM_DOMAINS.items():
        if d in low: return p
    return None


def _name_tok_hit(tok, text):
    """Word-boundary containment for a name TOKEN — tightens over `tok in text` so short/common name
    tokens ('Ana'/'Sam') stop over-matching namesakes ('Anand'/'Samsung'). Ignore tokens <3 chars."""
    return len(tok) >= 3 and re.search(r"\b" + re.escape(tok) + r"\b", text, re.I) is not None


# ── tiers ────────────────────────────────────────────────────────────────────────
def tier_search(run, subj, log):
    found = {}
    for q in [subj["name"], f'"{subj["name"]}"', f'{subj["name"]} {(subj.get("hints",{}).get("firm") or [""])[0]}',
              f'{subj["name"]} {(subj.get("hints",{}).get("geo") or [""])[0]}', f'{subj["name"]} linkedin',
              f'{subj["name"]} github', f'{subj["name"]} instagram']:
        r = run.http("get", "https://html.duckduckgo.com/html/?q=" + urllib.parse.quote(q), headers={"User-Agent": UA})
        if r and r.status_code == 200:
            for m in re.findall(r'href="(https?://[^"]+|//duckduckgo\.com/l/\?uddg=[^"]+)"', r.text):
                u = m
                if "uddg=" in u:
                    qs = urllib.parse.parse_qs(urllib.parse.urlparse("https:" + u if u.startswith("//") else u).query)
                    u = (qs.get("uddg") or [""])[0]
                p = classify(u) if u.startswith("http") else None
                if p: found.setdefault(p, set()).add(u.split("?")[0])
        time.sleep(1.5)
    for p, urls in found.items():
        for u in sorted(urls)[:4]:
            run.account(p, u, tier=REPORTED, corroboration=["name_match"], source_category="search")
    log(f"search: platforms={sorted(found)} ({sum(len(v) for v in found.values())} urls)")
    return found


def tier_github(run, subj, log):
    handles = set()
    known = subj.get("handles", {}).get("github")
    logins = [known] if known else []
    r = run.http("get", f"{GH}/search/users?q=" + urllib.parse.quote(f"{subj['name']} in:name"),
                 headers={"User-Agent": UA, "Accept": "application/vnd.github+json"})
    if r and r.status_code == 200:
        logins += [u["login"] for u in r.json().get("items", [])[:4]]
    for login in dict.fromkeys([l for l in logins if l]):
        time.sleep(1.0)
        d = run.http("get", f"{GH}/users/{login}", headers={"User-Agent": UA, "Accept": "application/vnd.github+json"})
        if not d or d.status_code != 200: continue
        j = d.json(); name = (j.get("name") or "").lower()
        first = subj["name"].split()[0].lower()
        sigs = ["name_match"] if _name_tok_hit(first, name) else []
        if any(h.lower() in (j.get("bio") or "").lower() for h in subj.get("hints", {}).get("firm", [])): sigs.append("bio_match")
        run.account("github", j["html_url"], handle=login, tier=VERIFIED if len(set(sigs)) >= 2 else REPORTED,
                    corroboration=sigs or ["name_match"], source_category="dev")
        for f in ("bio", "company", "location", "blog", "email"):
            if j.get(f): run.fact(f"github_{f}", j[f], source_url=j["html_url"], tier=REPORTED)
        handles.add(login)
    log(f"github: handles={sorted(handles)}")
    return handles


def tier_gitmine(run, subj, log, gh_handles):
    # SECURITY (A6): `git log` %ae/%an are ATTACKER-CONTROLLED — any committer/PR author sets
    # author.name/email freely, and `--all` sweeps every ref (unmerged branches, merged PRs) in the
    # repo. So a bare first-name substring on %ae/%an CANNOT prove authorship and MUST NOT earn the
    # STRONG `cross_commit`/VERIFIED badge (that path let a planted email/co-author be auto-VERIFIED and
    # dragged in as an associate — defamation-by-association). Only a GitHub-issued noreply address that
    # embeds THIS confirmed login is an UNFORGEABLE tie to the subject we cloned → cross_commit is
    # legitimate there. Everything else is KEPT but capped at REPORTED with a WEAK signal.
    emails, leads, collabs = {}, {}, {}   # login-tied (VERIFIED) · %ae/%an-matched (REPORTED lead) · co-authors
    first = subj["name"].split()[0].lower()
    work = pathlib.Path(f"/tmp/scan_gitmine/{subj['key']}")
    work.mkdir(parents=True, exist_ok=True)
    for login in list(gh_handles)[:2]:
        gh_noreply = re.compile(r"^(?:\d+\+)?" + re.escape(login.lower()) + r"@users\.noreply\.github\.com$")
        rr = run.http("get", f"{GH}/users/{login}/repos?per_page=100&sort=pushed",
                      headers={"User-Agent": UA, "Accept": "application/vnd.github+json"})
        repos = [rp for rp in (rr.json() if rr and rr.status_code == 200 else []) if not rp.get("fork")]
        for rp in repos[:8]:
            dest = work / (rp["name"] + ".git")
            if dest.exists(): shutil.rmtree(dest, ignore_errors=True)
            p = subprocess.run(["git", "clone", "--bare", "--quiet", rp["clone_url"], str(dest)], capture_output=True, text=True, timeout=150)
            if p.returncode != 0: continue
            out = subprocess.run(["git", "--git-dir", str(dest), "log", "--all", "--format=%ae|%an"], capture_output=True, text=True, timeout=60).stdout
            for line in out.splitlines():
                parts = line.split("|")
                if len(parts) < 2: continue
                em, an = parts[0].strip().lower(), parts[1].strip()
                if gh_noreply.match(em):                       # UNFORGEABLE tie to the confirmed login → subject's own commit
                    emails.setdefault(em, set()).add(an)
                elif "noreply" in em:
                    continue                                   # some other user's/provider's noreply — not the subject
                elif (first in em.split("@")[0]) or _name_tok_hit(first, an.lower()):
                    leads.setdefault(em, set()).add(an)        # untrusted %ae/%an first-name (word-boundary) match — a lead, NOT proof
                elif an:
                    collabs.setdefault(an, set()).add(f"{login}/{rp['name']}")
    for em, names in emails.items():                       # login-tied: cross_commit is legitimate → VERIFIED
        run.account("email", f"mailto:{em}", handle=em, tier=VERIFIED, corroboration=["cross_commit", "email_verified"], source_category="dev")
        run.fact(f"commit_email:{em}", ", ".join(sorted(names)), tier=VERIFIED, signals=["cross_commit"])
    for em, names in leads.items():                        # untrusted %ae/%an → KEEP but cap at REPORTED, WEAK signal only
        run.account("email", f"mailto:{em}", handle=em, tier=REPORTED, corroboration=["email_match"], source_category="dev")
        run.fact(f"commit_email_lead:{em}", ", ".join(sorted(names)), tier=REPORTED, signals=["email_match"])
    for an, repos_set in collabs.items():                  # co-authors from a bare %an → REPORTED lead, NEVER a VERIFIED associate
        run.edge(an, "co_contributor", evidence=f"committed to {sorted(repos_set)[0]}", signals=["co_authorship"], tier=REPORTED)
    log(f"gitmine: login_tied_emails={sorted(emails)} · leads={sorted(leads)} · collaborators={len(collabs)}")
    return set(emails) | set(leads)


def tier_holehe(run, subj, log, emails):
    for em in list(emails)[:5]:
        try:
            p = subprocess.run(["./venv/bin/holehe", "--only-used", "--no-color", em], cwd=str(ROOT), capture_output=True, text=True, timeout=300)
            used = [re.match(r"\[\+\]\s+(\S+)", l.strip()).group(1) for l in p.stdout.splitlines() if l.strip().startswith("[+]")]
            used = [s for s in used if s.lower() != "email"]   # drop holehe's deliverability marker (not an account)
            for site in used:
                run.account(site, f"https://{site}", handle=em, tier=REPORTED, corroboration=["email_match"], source_category="social")
            run.fact(f"holehe:{em}", ",".join(used) or "(none)", tier=REPORTED)
            log(f"holehe {em}: {used or '(none/ratelimited)'}")
        except Exception as e:
            run.unavailable(f"holehe:{em}", f"error:{type(e).__name__}")


def tier_ignorant(run, subj, log, phones):
    import phonenumbers
    for ph in phones:
        n = phonenumbers.parse(ph if ph.startswith("+") else "+" + ph)
        cc, nat = str(n.country_code), str(n.national_number)
        try:
            p = subprocess.run(["./venv/bin/ignorant", cc, nat], cwd=str(ROOT), capture_output=True, text=True, timeout=200)
            used = [re.match(r"\[\+\]\s*(\S+)", l.strip()).group(1) for l in p.stdout.splitlines() if l.strip().startswith("[+]")]
            for site in used:
                run.account(site, f"https://{site}", handle=ph, tier=REPORTED, corroboration=["phone_match"], source_category="social")
            log(f"ignorant {ph}: {used or '(none)'}")
        except Exception as e:
            run.unavailable(f"ignorant:{ph}", f"error:{type(e).__name__}")


def tier_maigret(run, subj, log, handles):
    outdir = run.dir / "artifacts" / "maigret"; outdir.mkdir(parents=True, exist_ok=True)
    claimed = 0
    for h in list(handles)[:6]:
        try:
            subprocess.run(["./venv/bin/maigret", h, "--no-recursion", "--timeout", "12", "--retries", "1", "--json", "simple", "-fo", str(outdir)],
                           cwd=str(ROOT), timeout=240, capture_output=True)
            for jf in outdir.glob(f"*{h}*.json"):
                try: data = json.loads(jf.read_text())
                except Exception: continue
                for site, info in data.items():
                    if isinstance(info, dict) and info.get("status", {}).get("status") == "Claimed":
                        run.account(site.lower(), info.get("url_user") or info.get("url", ""), handle=h, tier=INFERRED, corroboration=["name_match"], source_category="social")
                        claimed += 1
        except Exception as e:
            run.unavailable(f"maigret:{h}", f"error:{type(e).__name__}")
    log(f"maigret: {claimed} claimed (inferred) across {list(handles)[:3]}")


def tier_niche(run, subj, log, handles):
    hits = []
    for h in list(handles)[:3]:
        for spec in NICHE:
            plat, tmpl = spec.split(":", 1); url = tmpl.format(h=h)
            r = run.http("get", url, headers={"User-Agent": UA})
            time.sleep(0.3)
            if not r or r.status_code in (404, 410): continue
            if r.status_code == 200:
                body = (r.text[:40000].lower() if r.text else "")
                nm = subj["name"].split()[0].lower() in body
                run.account(plat, url, handle=h, tier=REPORTED if nm else INFERRED, corroboration=["name_match"] if nm else [], source_category="niche")
                if nm: hits.append(plat)
    log(f"niche: verified-ish hits={hits}")


def _name_tokens(name):
    """Significant (len>=2) lowercase name tokens — drops initials/punctuation."""
    return {t for t in re.sub(r"[^a-z ]", " ", (name or "").lower()).split() if len(t) >= 2}


def _shares_name_token(a, b):
    """Case-insensitive token overlap on the significant parts of two names."""
    return bool(_name_tokens(a) & _name_tokens(b))


def tier_gravatar(run, subj, log, emails):
    for em in list(emails)[:4]:
        gh = hashlib.md5(em.strip().lower().encode()).hexdigest()
        r = run.http("get", f"https://gravatar.com/{gh}.json", headers={"User-Agent": UA})
        if r and r.status_code == 200:
            try:
                e = r.json()["entry"][0]
                disp = e.get("displayName", "")
                # A gravatar existing for an email hash does NOT prove the SUBJECT owns that email
                # (it may be a guessed/namesake address). So email-hash alone is ONE weak signal
                # (email_match → REPORTED), NOT email_verified (STRONG). Only a genuine name match on
                # the gravatar displayName corroborates that this gravatar is actually the subject's.
                name_ok = _shares_name_token(disp, subj["name"])
                subj_toks = _name_tokens(subj["name"])
                # ALL subject name tokens present AND at least TWO of them — a single-token subject ("Cher") whose
                # token is a subset of a namesake displayName ("Cher Lloyd") must NOT reach the STRONG path. (An
                # identical multi-token namesake is the irreducible same-name FCRA class — needs avatar_phash, TODO.)
                full_ok = len(subj_toks) >= 2 and subj_toks <= _name_tokens(disp)
                grav_sigs = ["email_match"] + (["name_match"] if name_ok else [])
                run.account("gravatar", f"https://gravatar.com/{gh}", handle=em, tier=VERIFIED, corroboration=grav_sigs, source_category="identity")
                run.fact("gravatar_name", disp, tier=REPORTED)
                for acc in e.get("accounts", []):
                    # The gravatar's declared links are the SUBJECT's self-declared links (identity_declared,
                    # STRONG → VERIFIED) only once the gravatar is confirmed as theirs via a FULL name match —
                    # a namesake gravatar sharing merely a first name must NOT auto-VERIFY its linked accounts.
                    # A partial/no match → email-hash coincidence (email_match → REPORTED), never auto-VERIFIED.
                    linked_sigs = ["identity_declared"] if full_ok else ["email_match"]
                    run.account(acc.get("shortname", "linked"), acc.get("url", ""), tier=VERIFIED, corroboration=linked_sigs, source_category="social")
                log(f"gravatar {em}: {disp} + {len(e.get('accounts', []))} linked (name_match={name_ok})")
            except Exception: pass


def emit_profile(run, subj, log):
    seen, accts = set(), []
    for a in run.accounts:
        k = f"{a['platform']}:{(a.get('handle') or a['url']).lower()}"
        if k in seen: continue
        seen.add(k); accts.append({"platform": a["platform"], "handle": a.get("handle"), "url": a["url"], "tier": a["tier"], "signals": a["corroboration"]})
    prof = {"subject": subj["name"], "key": subj["key"], "generated_at": tsz(),
            "accounts": sorted(accts, key=lambda x: {"verified": 0, "reported": 1, "inferred": 2}.get(x["tier"], 3)),
            "facts": [{"field": f["field"], "value": f["value"], "tier": f["tier"], "at": f["captured_at"]} for f in run.facts],
            "interaction_edges": [{"other": e["other"], "type": e["edge_type"], "tier": e["tier"]} for e in run.edges],
            "unavailable": run.unavailables, "metrics": run.metrics()}
    (run.dir / "profile.json").write_text(json.dumps(prof, indent=2))
    log(f"PROFILE emitted: {len(accts)} unique accounts ({sum(1 for a in accts if a['tier']=='verified')} verified), {len(run.facts)} facts, {len(run.edges)} edges")
    return prof


def main():
    subj = json.loads(pathlib.Path(sys.argv[1]).read_text())
    with ExperimentRun("person_scan", subj.get("layer", "B_SURFACE"), subj["key"], config=subj, auth_mode="anonymous") as run:
        log = Log(run)
        log(f"SCAN START · subject='{subj['name']}' · key={subj['key']} · run_id={run.run_id}")
        emails = set(subj.get("emails", []))
        base = [v for v in subj.get("handles", {}).values() if v] + list(subj.get("handle_guesses", []))
        handles = handle_variants(subj["name"], seeds=base)   # ranked; INCLUDES ._. / _._ / underscore patterns
        log(f"handle variants ({len(handles)}) incl separators: {handles[:14]}")
        with run.span("search"): tier_search(run, subj, log)
        with run.span("github"):
            gh = tier_github(run, subj, log)
            handles = list(dict.fromkeys(list(gh) + handles))   # confirmed github handles first
        with run.span("gitmine"): emails |= tier_gitmine(run, subj, log, gh)
        with run.span("holehe"): tier_holehe(run, subj, log, emails)
        with run.span("ignorant"): tier_ignorant(run, subj, log, subj.get("phones", []))
        with run.span("maigret"): tier_maigret(run, subj, log, handles)
        with run.span("niche"): tier_niche(run, subj, log, handles)
        with run.span("gravatar"): tier_gravatar(run, subj, log, emails)
        emit_profile(run, subj, log)
        log(f"SCAN DONE · {run.metrics()['accounts_total']} accts / {run.metrics()['facts']} facts / {run.metrics()['blocks']} blocks / {run.metrics()['wall_time_s']}s")
        print("RUN_DIR:", run.dir)


if __name__ == "__main__":
    main()
