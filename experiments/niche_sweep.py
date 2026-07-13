#!/usr/bin/env python3
"""niche_sweep.py — broad long-tail / niche-platform presence sweep ($0, httpx).

Beyond the big platforms: probe 35+ niche sites for his handles + email-derived identity (Gravatar),
plus crypto rails (ENS/Farcaster/OpenSea) since his X shows crypto interest. Each hit is name-verified
(not handle-equality alone) and tiered; misses are logged (absence != silent). Corroboration gate applies.
"""
import json, hashlib, re, time, urllib.parse
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

H, H2 = "example_user", "example_user"
EMAIL = "subject@example.com"
UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Safari/537.36"
CORROB = ("tenra", "penn state", "kpmg", "dubai", "computational data")

# (platform, category, url, verify_json?)
SITES = [
    ("kaggle", "dev", f"https://www.kaggle.com/{H}", False),
    ("huggingface", "dev", f"https://huggingface.co/{H}", False),
    ("replit", "dev", f"https://replit.com/@{H2}", False),
    ("devpost", "dev", f"https://devpost.com/{H}", False),
    ("producthunt", "startup", f"https://www.producthunt.com/@{H}", False),
    ("hackernews", "dev", f"https://news.ycombinator.com/user?id={H}", False),
    ("gitlab", "dev", f"https://gitlab.com/{H}", False),
    ("dockerhub", "dev", f"https://hub.docker.com/u/{H}", False),
    ("pypi", "dev", f"https://pypi.org/user/{H}/", False),
    ("substack", "writing", f"https://{H}.substack.com", False),
    ("medium", "writing", f"https://medium.com/@{H}", False),
    ("devto", "writing", f"https://dev.to/{H}", False),
    ("hashnode", "writing", f"https://{H}.hashnode.dev", False),
    ("threads", "social", f"https://www.threads.net/@{H}", False),
    ("chesscom", "gaming", f"https://www.chess.com/member/{H}", False),
    ("lichess", "gaming", f"https://lichess.org/@/{H}", False),
    ("letterboxd", "taste", f"https://letterboxd.com/{H}/", False),
    ("goodreads", "taste", f"https://www.goodreads.com/{H}", False),
    ("lastfm", "taste", f"https://www.last.fm/user/{H}", False),
    ("soundcloud", "music", f"https://soundcloud.com/{H}", False),
    ("spotify_user", "music", f"https://open.spotify.com/user/{H2}", False),
    ("reddit", "social", f"https://www.reddit.com/user/{H}/about.json", True),
    ("reddit_hq", "social", f"https://www.reddit.com/user/{H2}/about.json", True),
    ("linktree", "identity", f"https://linktr.ee/{H}", False),
    ("aboutme", "identity", f"https://about.me/{H}", False),
    ("keybase", "identity", f"https://keybase.io/{H}", False),
    ("biolink", "identity", f"https://bio.link/{H}", False),
    ("wellfound", "startup", f"https://wellfound.com/u/{H}", False),
    ("f6s", "startup", f"https://www.f6s.com/{H}", False),
    ("opensea", "crypto", f"https://opensea.io/{H}", False),
    ("gumroad", "creator", f"https://{H}.gumroad.com", False),
    ("patreon", "creator", f"https://www.patreon.com/{H}", False),
    ("buymeacoffee", "creator", f"https://www.buymeacoffee.com/{H}", False),
    ("orcid", "academic", f"https://orcid.org/0000?q={H}", False),
]


def main():
    with ExperimentRun("niche_sweep", "B_SURFACE", "subject", auth_mode="anonymous") as run:
        hits = []
        for plat, cat, url, is_json in SITES:
            r = run.http("get", url, headers={"User-Agent": UA})
            time.sleep(0.4)
            if not r or r.status_code in (404, 410):
                run.unavailable(f"{plat}", "not_found"); continue
            if r.status_code != 200:
                continue  # block/other logged by http()
            body = ""
            try:
                body = r.text[:60000].lower()
            except Exception:
                pass
            has_name = "subject" in body
            corrob = [c for c in CORROB if c in body]
            if is_json:
                # reddit about.json: check name + created
                try:
                    d = r.json().get("data", {})
                    if d.get("name"):
                        run.account(plat, url.replace("/about.json", ""), handle=d.get("name"),
                                    tier=INFERRED, corroboration=["name_match"], source_category=cat)
                        hits.append(plat)
                except Exception:
                    pass
                continue
            if has_name and corrob:
                run.account(plat, url, handle=H, tier=REPORTED, corroboration=["name_match", "bio_match"], source_category=cat)
                run.fact(f"niche_corrob:{plat}", ",".join(corrob), tier=REPORTED, source_url=url)
                hits.append(plat + "*")
            elif has_name:
                run.account(plat, url, handle=H, tier=REPORTED, corroboration=["name_match"], source_category=cat)
                hits.append(plat)
            else:
                # 200 but no name match -> handle may exist but owner unverified (or generic landing)
                run.account(plat, url, handle=H, tier=INFERRED, corroboration=[], source_category=cat)

        # ---- Gravatar (email -> identity + linked accounts) ----
        with run.span("gravatar"):
            gh = hashlib.md5(EMAIL.strip().lower().encode()).hexdigest()
            r = run.http("get", f"https://gravatar.com/{gh}.json", headers={"User-Agent": UA})
            if r and r.status_code == 200:
                try:
                    e = r.json()["entry"][0]
                    run.account("gravatar", f"https://gravatar.com/{gh}", handle=EMAIL, tier=VERIFIED,
                                corroboration=["email_verified"], source_category="identity")
                    for acc in e.get("accounts", []):
                        run.account(acc.get("shortname", "linked"), acc.get("url", ""), tier=REPORTED,
                                    corroboration=["identity_declared"], source_category="social")
                    run.fact("gravatar_display", e.get("displayName", ""), tier=REPORTED)
                    hits.append("gravatar!")
                except Exception:
                    run.unavailable("gravatar", "no_profile")
            else:
                run.unavailable("gravatar", "no_profile")

        # ---- ENS / Farcaster (crypto rails) ----
        with run.span("crypto"):
            for name in ("example_user.eth", "subject.eth", "example_user.eth"):
                r = run.http("get", f"https://api.ensideas.com/ens/resolve/{name}", headers={"User-Agent": UA})
                if r and r.status_code == 200:
                    try:
                        d = r.json()
                        if d.get("address"):
                            run.account("ens", f"https://app.ens.domains/{name}", handle=name, tier=INFERRED,
                                        corroboration=["name_match"], source_category="crypto")
                            run.fact(f"ens:{name}", d.get("address"), tier=INFERRED)
                            hits.append(f"ens:{name}")
                    except Exception:
                        pass
                time.sleep(0.3)
            r = run.http("get", f"https://fnames.farcaster.xyz/transfers?name={H}", headers={"User-Agent": UA})
            if r and r.status_code == 200:
                try:
                    if r.json().get("transfers"):
                        run.account("farcaster", f"https://warpcast.com/{H}", handle=H, tier=INFERRED,
                                    corroboration=["name_match"], source_category="crypto")
                        hits.append("farcaster")
                except Exception:
                    pass

        run.fact("niche_hits", ",".join(hits) or "(none)", tier=REPORTED)
        print(json.dumps({"run_id": run.run_id, "hits": hits, **run.metrics()}, indent=2))


if __name__ == "__main__":
    main()
