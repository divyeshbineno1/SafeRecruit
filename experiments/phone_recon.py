#!/usr/bin/env python3
"""phone_recon.py — passive phone-OSINT on a consented number (logged through obs.py).

Given a phone number, recover: carrier/region/line-type (libphonenumber, offline, authoritative) +
which platforms it's registered on (ignorant → Instagram/Amazon/Snapchat, no SMS to the subject).
Passive only — never triggers a password-reset/OTP that would notify the subject. Corroboration gate
applies (phone→account is one signal → `reported`; ownership of the number itself is operator-declared).
"""
import json, subprocess, re
import phonenumbers
from phonenumbers import carrier, geocoder, timezone as phz
from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED

NUM = "+10000000000"
CC, NAT = "971", "567791143"


def main():
    with ExperimentRun("phone_recon", "A_ANCHOR", "subject", auth_mode="anonymous") as run:
        n = phonenumbers.parse(NUM)
        ltype = {0: "FIXED_LINE", 1: "MOBILE", 2: "FIXED_OR_MOBILE"}.get(phonenumbers.number_type(n), str(phonenumbers.number_type(n)))
        run.account("phone", f"tel:{NUM}", handle=NUM, tier=VERIFIED, corroboration=["identity_declared"], source_category="identity")
        run.fact("phone_e164", phonenumbers.format_number(n, phonenumbers.PhoneNumberFormat.E164), tier=VERIFIED, signals=["identity_declared"])
        run.fact("phone_valid", phonenumbers.is_valid_number(n), tier=VERIFIED)
        run.fact("phone_carrier", carrier.name_for_number(n, "en"), tier=VERIFIED)
        run.fact("phone_region", geocoder.description_for_number(n, "en"), tier=VERIFIED)
        run.fact("phone_timezone", ",".join(phz.time_zones_for_number(n)), tier=VERIFIED)
        run.fact("phone_line_type", ltype, tier=VERIFIED)

        with run.span("ignorant"):
            used, ratelimited = [], []
            try:
                p = subprocess.run(["./venv/bin/ignorant", CC, NAT], capture_output=True, text=True, timeout=220)
                for line in p.stdout.splitlines():
                    s = line.strip()
                    m = re.match(r"\[\+\]\s*(\S+)", s)
                    x = re.match(r"\[x\]\s*(\S+)", s)
                    if m:
                        site = m.group(1); used.append(site)
                        run.account(site, f"https://{site}", handle=NUM, tier=REPORTED,
                                    corroboration=["phone_match"], source_category="social")
                    elif x:
                        ratelimited.append(x.group(1))
            except Exception as e:
                run.unavailable("ignorant", f"error:{type(e).__name__}")
            run.fact("phone_registered_on", ",".join(used) or "(none/rate-limited)", tier=REPORTED)
            if ratelimited:
                run.unavailable("ignorant_ratelimited", ",".join(ratelimited))
            # the IG registration is a strong contextual link to his known IG (example_user)
            if any("instagram" in u for u in used):
                run.fact("phone_links_to_ig", "number registered on Instagram — very likely his @example_user (name+geo+IG all Dubai)", tier=REPORTED, signals=["phone_match", "geo_match"])

        print(json.dumps({"run_id": run.run_id, "registered_on": used, **run.metrics()}, indent=2))
        print("RUN_DIR:", run.dir)


if __name__ == "__main__":
    main()
