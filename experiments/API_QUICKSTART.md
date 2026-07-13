# Deep-Scan API — quickstart (test it out)

The champion pipeline behind one HTTP call. Implemented in `api.py` over `scan.py` (the $0 tiers) +
`obs.py` (keep-all / corroboration / timestamps) + the authenticated IG read + a geo/entity
**inference** stage (the "Jumeirah → Dubai" corroboration) + a **parsed summary**. Zero new deps.

## 1. Start it (already running on :8099 in this session)

```bash
cd experiments
API_PORT=8099 ./venv/bin/python api.py         # -> http://127.0.0.1:8099 ; runs land in experiments/runs/
```

Health + which consented sessions are loaded:
```bash
curl -s http://127.0.0.1:8099/healthz
curl -s http://127.0.0.1:8099/sessions/schema  # per-platform required cookies (the paste contract)
```

## 2. Run subject — the FULL champion scan (~5 min: gitmine + maigret + authenticated IG)

```bash
curl -s -XPOST http://127.0.0.1:8099/deep-scan -H 'content-type: application/json' -d '{
  "subject": {
    "name": "subject example", "key": "subject",
    "handles": { "github": "example_user", "instagram": "example_user", "twitter": "example_user", "linkedin": "example_user" },
    "phones": ["+10000000000"],
    "hints": { "firm": ["tenra","kpmg"], "geo": ["dubai"] }
  },
  "config":  { "depth": 0, "layers": ["A","B","C","E","F"], "ig_pages": 3, "policy_profile": "dev" },
  "sessions": [ { "platform": "instagram", "auth_mode": "cookie_inject", "cookies": {} } ]
}'
# -> 202 { "scan_id": "…", "poll": "GET /deep-scan/{id}/profile" }
```

> The `sessions[]` entry with **empty `cookies`** means "use the operator's own consented Instagram
> session from `.secrets/cookies.json`" (keeps the cookie value off the command line). To paste a token
> explicitly instead, see §5.

### FAST test (~90 s: skip the slow username-enumeration tiers, keep the champion finds + IG)
```bash
curl -s -XPOST http://127.0.0.1:8099/deep-scan -H 'content-type: application/json' -d '{
  "subject": { "name": "subject example", "key": "subject",
               "handles": { "github": "example_user", "instagram": "example_user" },
               "phones": ["+10000000000"], "hints": { "firm": ["tenra","kpmg"], "geo": ["dubai"] } },
  "config":  { "skip": ["search","maigret","niche"], "ig_pages": 2 },
  "sessions": [ { "platform": "instagram", "auth_mode": "cookie_inject", "cookies": {} } ]
}'
```

## 3. Watch it / get the result

```bash
ID=<scan_id from the 202>
curl -s http://127.0.0.1:8099/deep-scan/$ID            # {status, phase, metrics}
curl -s http://127.0.0.1:8099/deep-scan/$ID/events     # the timestamped run.log (live)
curl -s http://127.0.0.1:8099/deep-scan/$ID/profile | ./venv/bin/python -c \
  'import sys,json;print(json.load(sys.stdin)["summary_markdown"])'   # the PARSED SUMMARY
```

The `/profile` response has: `summary_markdown` (the narrative), `summary` (structured:
verified_accounts / recovered_emails / smart_inferences / network_edges / not_available), and
`profile` (the full keep-all merged graph). Files also land in `runs/$ID/` (`summary.md`,
`profile.json`, `result.json`, `run.log`, `events.jsonl`, `raw/`).

## 4. What the champion pipeline produces (verified live on subject)

- 🔑 **private email recovered from commit history** — `subject@example.com` (cross_commit → VERIFIED)
- 🧠 **smart inference (the Jumeirah layer)** — **Penn State** corroborated across GitHub + IG (2 sources
  → VERIFIED), **Dubai** + **Golf** inferred from his IG captions. Add more venues in `api.py::GAZETTEER`.
- 🕸️ **interaction graph** — 5 VERIFIED co-contributor edges (git) + @mention edges from his own IG captions
- 🚫 **absence surfaced** — every block (recaptcha / 403 / connect-error) listed with a reason, never silent
- keep-all + corroboration gate, every datum timestamped, $0.

## 5. Paste your OWN session token (the general path)

Any of these three forms works per `sessions[]` entry:
```jsonc
{ "platform":"instagram", "auth_mode":"cookie_inject", "cookies": { "sessionid":"PASTE", "csrftoken":"PASTE" } }
{ "platform":"x",         "auth_mode":"cookie_inject", "raw_cookie_header":"auth_token=…; ct0=…" }
{ "platform":"linkedin",  "auth_mode":"cdp_attach",   "cdp_url":"http://127.0.0.1:9222" }   // inject is refused for LinkedIn
```
Get a cookie: Chrome DevTools → Application → Cookies → pick the platform → copy the value(s) in
`GET /sessions/schema`. **LinkedIn** must use `cdp_attach` (attach to your own logged-in browser) — the
API refuses `cookie_inject` for it because injecting `li_at` into a fresh browser rotates it and logs you out.

## 6. Consent-seed cross-verify (no session) — when the subject gives you an email/phone

```bash
curl -s -XPOST http://127.0.0.1:8099/verify -H 'content-type: application/json' -d '{
  "subject": { "key":"subject", "emails":["subject@example.com"], "phones":["+10000000000"] }
}' | ./venv/bin/python -c 'import sys,json;print(json.load(sys.stdin)["summary_markdown"])'
# holehe/gravatar on the email, phone validation/registration on the phone; gov-ID fields refused in code.
```

## Full engine (expanded) — all tiers, max-info

The pipeline now runs, in order: **web_research** (headless Google/Bing dorking → follow links → extract
HTML+PDF content) → search → github → gitmine → holehe → ignorant → maigret → niche → gravatar →
**instagram_auth** → **linkedin_auth** (Voyager) → **twitter/x_auth** (GraphQL) → **inference** →
(depth≥1) **associate recursion** (GitHub co-contributors + IG/X social mentions).

**Max-info command** (all authenticated sessions from `.secrets` by default, depth-1):
```bash
curl -s -XPOST http://127.0.0.1:8099/deep-scan -H 'content-type: application/json' -d '{
  "subject": { "name": "subject example", "key": "subject",
    "handles": { "github":"example_user","instagram":"example_user","twitter":"example_user","linkedin":"example_user" },
    "phones": ["+10000000000"], "hints": { "firm":["tenra","kpmg"], "geo":["dubai"] } },
  "config": { "depth": 1, "max_associates": 12, "web_follow": 12, "ig_pages": 3 },
  "sessions": []
}'
# sessions:[] → uses ALL your consented .secrets sessions (instagram+linkedin+twitter). ~10-12 min full.
# For a GitHub token (raises the 60/hr API cap to 5000/hr): GITHUB_TOKEN=ghp_… before starting api.py
```

Config knobs: `web_follow` (pages/docs to extract), `max_associates`, `ig_pages`, `skip:[tiers]`, `depth`.

## Notes / honest limits
- **Depth-0** today (subject + their first-degree edges/inference). Associate-**recursion** (expanding a
  neighbor into a full sub-scan) is the documented next step — a scan is currently one subject.
- Full scan ~5 min is dominated by `maigret` (username enumeration) + the IG browser read; use `skip` for speed.
- Session tokens are consented/operator-own, transient, names-only in logs; rotate after use.
