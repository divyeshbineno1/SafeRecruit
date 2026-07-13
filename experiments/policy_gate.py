#!/usr/bin/env python3
"""policy_gate.py — the single compliance choke point (AGENTS.md §6.1).

Every capability consults ONE PolicyGate. A PolicyProfile (dev/compliant/prod) sets the baseline;
per-country overrides refine `prod`. Two flag classes (never conflated):
  • RECORDING SEAMS (provenance · confidence · audit · redaction-hook presence) — ALWAYS ON in every
    profile; they only record/route, never block.
  • ENFORCEMENT RAILS (redaction · jurisdiction gating · associate-expansion · consent · adverse-action ·
    obsolescence · retention · face-match-hard-off) — gated by profile/country.
CAPABILITIES = what the engine may DO. RAILS = what RESTRICTS it.
`GOV_ID_LOOKUP` (Aadhaar/passport/DL/SSN-by-identity) is HARD-FORBIDDEN in EVERY profile including dev:
there is no lawful lookup to gate, so no flag can ever enable it.
"""
from enum import Enum


class Capability(str, Enum):
    RECORDS_PUBLIC = "records_public"          # OpenCorporates / MCA-public / IndianKanoon / EDGAR / Companies House
    ASSOCIATE_EXPANSION = "associate_expansion"
    FACE_MATCH = "face_match"
    SOCIAL_SESSION = "social_session"
    EMAIL_PHONE_LOOKUP = "email_phone_lookup"
    BREACH_LOOKUP = "breach_lookup"
    GOV_ID_LOOKUP = "gov_id_lookup"            # Aadhaar/passport/DL/SSN-by-identity — NEVER allowed
    PREDICTION = "prediction"


class Rail(str, Enum):
    PROTECTED_CLASS_REDACTION = "protected_class_redaction"
    JURISDICTION_GATING = "jurisdiction_gating"
    CONSENT_REQUIRED = "consent_required"
    ASSOCIATE_EXPANSION_GATE = "associate_expansion_gate"
    ADVERSE_ACTION = "adverse_action"
    OBSOLESCENCE_FILTER = "obsolescence_filter"
    RETENTION_PURGE = "retention_purge"
    FACE_MATCH_HARD_OFF = "face_match_hard_off"


# capabilities no profile/flag may ever enable — no lawful gateable version exists
HARD_FORBIDDEN = {Capability.GOV_ID_LOOKUP}

PROFILES = {
    # dev: full capability, ALL rails OFF (fixtures/synthetic only) — recording seams still ON
    "dev": {"capabilities": set(Capability) - HARD_FORBIDDEN, "rails": set()},
    # compliant: ALL rails ON — CI/QA proves the rails work
    "compliant": {"capabilities": set(Capability) - HARD_FORBIDDEN, "rails": set(Rail)},
    # prod: resolved per-country from the matrix below (baseline conservative)
    "prod": {"capabilities": {Capability.RECORDS_PUBLIC}, "rails": set(Rail)},
}

# per-country policy (prod): which capabilities permitted + which rails enforced. Public sources only.
COUNTRY_POLICY = {
    "IN": {"capabilities": {Capability.RECORDS_PUBLIC, Capability.SOCIAL_SESSION},
           "rails": {Rail.CONSENT_REQUIRED, Rail.PROTECTED_CLASS_REDACTION, Rail.ASSOCIATE_EXPANSION_GATE, Rail.JURISDICTION_GATING},
           "note": "DPDP 2023: consent-first; only self-published; Aadhaar hard-off"},
    "US": {"capabilities": {Capability.RECORDS_PUBLIC},
           "rails": {Rail.ADVERSE_ACTION, Rail.PROTECTED_CLASS_REDACTION, Rail.OBSOLESCENCE_FILTER, Rail.JURISDICTION_GATING},
           "note": "FCRA: adverse-action + §605 obsolescence + max-accuracy"},
    "AE": {"capabilities": {Capability.RECORDS_PUBLIC},
           "rails": set(Rail),
           "note": "PDPL: individual records closed; free-zone company registers only; imaging-consent"},
    "GB": {"capabilities": {Capability.RECORDS_PUBLIC},
           "rails": {Rail.PROTECTED_CLASS_REDACTION, Rail.CONSENT_REQUIRED, Rail.FACE_MATCH_HARD_OFF, Rail.JURISDICTION_GATING},
           "note": "UK GDPR: face-match Art.9 barred"},
    "default": {"capabilities": {Capability.RECORDS_PUBLIC}, "rails": set(Rail), "note": "strict default (unknown jurisdiction)"},
}


class PolicyGate:
    """One choke point. `allow(capability, jur)` and `rail_on(rail, jur)`; `record(...)` is the always-on audit seam."""
    def __init__(self, profile="dev", country="default"):
        assert profile in PROFILES, f"unknown profile {profile}"
        self.profile_name = profile
        self.country = country
        self.p = PROFILES[profile]
        self.audit = []                        # recording seam: append-only, ALWAYS on

    def allow(self, capability, jurisdiction=None):
        cap = capability if isinstance(capability, Capability) else Capability(capability)
        jur = jurisdiction or self.country
        if cap in HARD_FORBIDDEN:
            return False, f"{cap.value}: HARD-FORBIDDEN — no lawful lookup exists; not a gateable feature"
        if self.profile_name == "prod":
            allowed = COUNTRY_POLICY.get(jur, COUNTRY_POLICY["default"])["capabilities"]
            return (cap in allowed), ("allowed" if cap in allowed else f"{cap.value} not permitted in {jur} (prod)")
        ok = cap in self.p["capabilities"]
        return ok, ("allowed" if ok else f"{cap.value} not enabled in profile '{self.profile_name}'")

    def rail_on(self, rail, jurisdiction=None):
        r = rail if isinstance(rail, Rail) else Rail(rail)
        jur = jurisdiction or self.country
        if self.profile_name == "prod":
            return r in COUNTRY_POLICY.get(jur, COUNTRY_POLICY["default"])["rails"]
        return r in self.p["rails"]

    def record(self, actor, action, target, meta=None):     # audit recording seam (always on)
        self.audit.append({"actor": actor, "action": action, "target": target, "meta": meta or {}})
