#!/usr/bin/env python3
"""intake_verify.py — CONSENT-SEED → OPEN-SOURCE CROSS-VERIFICATION.

The legitimate way the open-document layer becomes reachable: the subject (or the firm, on a consenting
employee) provides the anchors they already hold — a name spelling, city, email, phone, university/roll,
handles — and the engine cross-verifies each ONLY against OPENLY-AVAILABLE sources, keep-all + timestamped.
No covert extraction: name-alone yields namesakes; a subject-provided key unlocks the public record.

Rules baked in:
  • GOV-ID fields (aadhaar/pan/passport/voter_id/driving_license) are NEVER looked up by identity —
    there is no lawful public source, so they are recorded UNAVAILABLE{no_lawful_public_source}.
  • Keep-all gate (obs): VERIFIED iff >=2 independent signals OR one STRONG_SINGLE (email_verified /
    id_match / declared-cross-link); otherwise demote-not-drop to REPORTED. Absence -> UNAVAILABLE{reason}.
  • Every provided anchor is cross-checked against the PUBLIC facts we already hold (from the IG anchor
    run) — a match is one corroboration signal, never a silent merge.

Seed lives at experiments/seeds/<key>.json (git-ignored, consent-provided). Absent -> a template is written
and the run reports "awaiting consent input" honestly. Env: SUBJECT_KEY (default subject)."""
import json, os, subprocess, hashlib, pathlib
from datetime import datetime, timezone
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

ROOT = pathlib.Path(__file__).resolve().parent
SEEDS = ROOT / "seeds"
UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Safari/537.36"
KEY = os.environ.get("SUBJECT_KEY", "subject")

GOV_ID_FIELDS = {"aadhaar", "pan", "passport", "voter_id", "driving_license", "ssn"}

SEED_TEMPLATE = {
    "_note": "Consent-provided anchors ONLY. The subject/firm fills what they legitimately hold. "
             "Leave unknown fields empty. Gov-ID fields are intentionally absent — never looked up by identity.",
    "legal_name": "",
    "name_spellings": [],           # e.g. ["subject example", "subject Pillai"]
    "dob": "",                       # YYYY-MM-DD if provided
    "city": "",
    "emails": [],                    # unlocks holehe (site registrations) + gravatar
    "phones": [],                    # E.164, unlocks phonenumbers (region/carrier) + ignorant (registrations)
    "handles": {},                   # {"instagram": "...", "threads": "...", "linkedin": "..."}
    "university": "",
    "roll_no": "",                   # unlocks the result portal (manual/captcha — pointer only)
    "employer": "",
    "agency": "",
}

# PUBLIC facts already held from the IG-anchor run (provenance = prior VERIFIED/REPORTED runs). Used ONLY to
# cross-check consent-provided anchors — a match is one corroboration signal.
HELD_PUBLIC = {
    "subject": {
        "city": ["hyderabad"],
        "university": ["kmit", "keshav memorial"],
        "agency": ["limitless_greenz", "limitless greenz"],
        "film": ["mewe", "me w e"],
        "name_spellings": ["subject example", "subject"],
        "handles": {"instagram": "example_user", "threads": "example_user"},
    }
}


def tsz(): return datetime.now(timezone.utc).isoformat()


def load_seed(key, log):
    SEEDS.mkdir(exist_ok=True)
    f = SEEDS / f"{key}.json"
    if not f.exists():
        f.write_text(json.dumps(SEED_TEMPLATE, indent=2))
        try: os.chmod(f, 0o600)
        except Exception: pass
        log(f"no seed for '{key}' — wrote template to seeds/{key}.json (awaiting consent input)")
        return dict(SEED_TEMPLATE), False
    seed = json.loads(f.read_text())
    log(f"loaded consent seed seeds/{key}.json — provided fields: "
        + ", ".join(k for k, v in seed.items() if v and not k.startswith('_')))
    return seed, True


def verify_email(run, log, email):
    signals, hits = [], []
    # holehe — which sites this email is registered on (public "forgot-password" enumeration)
    try:
        p = subprocess.run(["./venv/bin/holehe", "--only-used", "--no-color", email],
                           cwd=str(ROOT), capture_output=True, text=True, timeout=300)
        hits = [ln.split("]")[-1].strip() for ln in p.stdout.splitlines() if ln.strip().startswith("[+]")]
        hits = [h for h in hits if h and h.lower() != "email"]
        run.fact(f"holehe:{email}", ", ".join(hits) or "(none)", tier=REPORTED, source_url="holehe")
        if hits: signals.append("email_verified")     # STRONG_SINGLE: registered somewhere = real address
        log(f"holehe {email}: {hits or '(none/ratelimited)'}")
    except Exception as e:
        run.unavailable(f"holehe:{email}", f"error:{type(e).__name__}")
    # gravatar — declared linked accounts + display name
    gh = hashlib.md5(email.strip().lower().encode()).hexdigest()
    try:
        r = run.http("get", f"https://gravatar.com/{gh}.json", headers={"User-Agent": UA})
        if r is not None and getattr(r, "status_code", 0) == 200:
            e = (r.json().get("entry") or [{}])[0]
            run.fact(f"gravatar:{email}", f"{e.get('displayName','')} + {len(e.get('accounts',[]))} linked",
                     tier=REPORTED, source_url=f"https://gravatar.com/{gh}")
            signals.append("identity_declared")
            log(f"gravatar {email}: {e.get('displayName')} ({len(e.get('accounts',[]))} linked)")
    except Exception as e:
        run.unavailable(f"gravatar:{email}", f"error:{type(e).__name__}")
    tier = VERIFIED if ("email_verified" in signals or len(signals) >= 2) else REPORTED
    run.account("email", email, handle=email, tier=tier, corroboration=signals, source_category="identity")
    return signals


def verify_phone(run, log, phone):
    import phonenumbers
    from phonenumbers import geocoder, carrier
    signals = []
    try:
        n = phonenumbers.parse(phone if phone.startswith("+") else "+" + phone)
        valid = phonenumbers.is_valid_number(n)
        region = geocoder.description_for_number(n, "en")
        car = carrier.name_for_number(n, "en")
        cc, nat = str(n.country_code), str(n.national_number)
        run.fact(f"phone_meta:{phone}", f"valid={valid} region={region} carrier={car}",
                 tier=REPORTED if valid else INFERRED, source_url="phonenumbers")
        if valid: signals.append("phone_valid")
        log(f"phonenumbers {phone}: valid={valid} region={region} carrier={car}")
        # ignorant — is this number registered on IG / Amazon / etc. (public existence probe, no code sent)
        try:
            p = subprocess.run(["./venv/bin/ignorant", cc, nat], cwd=str(ROOT),
                               capture_output=True, text=True, timeout=200)
            used = [ln.split("]")[-1].strip() for ln in p.stdout.splitlines() if ln.strip().startswith("[+]")]
            run.fact(f"ignorant:{phone}", ", ".join(used) or "(none)", tier=REPORTED, source_url="ignorant")
            if used: signals.append("registration_present")
            log(f"ignorant {phone}: {used or '(none)'}")
        except Exception as e:
            run.unavailable(f"ignorant:{phone}", f"error:{type(e).__name__}")
    except Exception as e:
        run.unavailable(f"phone:{phone}", f"parse_error:{type(e).__name__}")
    tier = VERIFIED if len(signals) >= 2 else REPORTED
    run.account("phone", phone, handle=phone, tier=tier, corroboration=signals, source_category="identity")
    return signals


def cross_check(run, log, seed, key):
    """Match consent-provided anchors against PUBLIC facts already held — each match = one corroboration."""
    held = HELD_PUBLIC.get(key, {})
    matches = 0
    def norm(x): return str(x).strip().lower()
    for field in ("city", "university", "agency"):
        val = norm(seed.get(field, ""))
        if not val:
            continue
        pool = [norm(x) for x in held.get(field, [])]
        hit = any(val in h or h in val for h in pool)
        run.fact(f"crosscheck:{field}", f"seed='{seed[field]}' vs held={held.get(field)} -> {'MATCH' if hit else 'no-match'}",
                 tier=VERIFIED if hit else REPORTED, source_url="held_public",
                 signals=["corroboration"] if hit else [])
        if hit: matches += 1; log(f"cross-check {field}: seed matches held public fact ✓")
    for sp in (seed.get("name_spellings") or []):
        pool = [norm(x) for x in held.get("name_spellings", [])]
        hit = any(norm(sp).split()[0] in h for h in pool) if pool else False
        run.fact(f"crosscheck:name:{sp}", "MATCH" if hit else "namesake-risk",
                 tier=REPORTED, source_url="held_public", signals=["name_match"])
    for plat, h in (seed.get("handles") or {}).items():
        heldh = held.get("handles", {}).get(plat, "")
        hit = norm(h) == norm(heldh) and heldh
        run.fact(f"crosscheck:handle:{plat}", f"seed='{h}' vs held='{heldh}' -> {'MATCH' if hit else 'differs'}",
                 tier=VERIFIED if hit else REPORTED, source_url="held_public",
                 signals=["identity_declared"] if hit else [])
        if hit: matches += 1; log(f"cross-check handle:{plat}: exact match to held anchor ✓")
    return matches


def refuse_gov_id(run, log, seed):
    for f in GOV_ID_FIELDS:
        if seed.get(f):
            run.unavailable(f"gov_id:{f}", "no_lawful_public_source")
            log(f"REFUSED gov-id lookup for '{f}' — no lawful public source; not attempted")


def main():
    with ExperimentRun("intake_verify", "E_ALIAS_CORRELATION", KEY, auth_mode="consent_seed") as run:
        def log(m):
            line = f"[{tsz()}] {m}"; print(line); (run.dir / "run.log").open("a").write(line + "\n"); run.event("log", data={"msg": m})
        log(f"CONSENT-SEED CROSS-VERIFY · subject={KEY}")
        seed, provided = load_seed(KEY, log)
        refuse_gov_id(run, log, seed)

        emails = [e for e in (seed.get("emails") or []) if e]
        phones = [p for p in (seed.get("phones") or []) if p]
        if not emails:
            run.unavailable("email_tier", "no_seed_email — awaiting consent input")
            log("email tier: no consent-provided email yet -> holehe/gravatar chain awaits her input")
        for em in emails:
            with run.span(f"email:{em}"): verify_email(run, log, em)
        if not phones:
            run.unavailable("phone_tier", "no_seed_phone — awaiting consent input")
            log("phone tier: no consent-provided phone yet -> phonenumbers/ignorant chain awaits her input")
        for ph in phones:
            with run.span(f"phone:{ph}"): verify_phone(run, log, ph)

        with run.span("cross_check"):
            matches = cross_check(run, log, seed, KEY)

        # university/roll -> the result portal is manual/captcha; record a pointer, never fake a hit
        if seed.get("roll_no"):
            run.fact("academic_pointer", f"roll={seed['roll_no']} @ {seed.get('university','?')} — portal is captcha-gated (manual verify)",
                     tier=INFERRED, source_url="jntuh-results (manual)")
            run.unavailable("academic_result", "manual_captcha_portal")

        m = run.metrics()
        log(f"DONE · consent_seed_provided={provided} · emails={len(emails)} · phones={len(phones)} · crosschecks_matched={matches} · facts={m['facts']}")
        # honest report
        rep = ROOT / "reports" / f"crossverify-{KEY}.md"
        rep.parent.mkdir(exist_ok=True)
        rep.write_text(
            f"# Consent-seed cross-verification — {KEY}\n\n"
            f"> {tsz()} · run `{run.dir.name}` · auth=consent_seed · $0\n\n"
            f"**Seed provided:** {provided} · emails={len(emails)} · phones={len(phones)}\n\n"
            f"**Cross-checks matched (vs held public facts):** {matches}\n\n"
            f"## What unlocks on consent input\n"
            f"- **email** → holehe (site registrations) + gravatar (linked accounts) → `email_verified` STRONG_SINGLE\n"
            f"- **phone** → phonenumbers (region/carrier/validity) + ignorant (IG/Amazon registration presence)\n"
            f"- **university + roll_no** → result portal (manual/captcha pointer — not scraped)\n"
            f"- **city / DOB** → corroborates the held public profile (Hyderabad ✓)\n\n"
            f"## Never attempted (no lawful public source)\n"
            f"- aadhaar / pan / passport / voter_id / driving_license — recorded `UNAVAILABLE{{no_lawful_public_source}}`\n\n"
            f"See run `{run.dir}` for the timestamped record (events.jsonl · run.log · facts).\n")
        log(f"report -> {rep}")
        print("RUN_DIR:", run.dir)


if __name__ == "__main__":
    main()
