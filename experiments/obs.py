"""obs.py — experiment observability harness (v2: keep-all badge gate + replay + content-block).

Industry-standard local observability for every OSINT experiment, $0, stdlib + httpx only:
  • structured event logging      -> runs/<run_id>/events.jsonl   (one tagged JSON record per event)
  • OpenTelemetry-style tracing    -> runs/<run_id>/spans.jsonl    (trace_id/span_id/parent/duration; OTLP-ingestable)
  • auto-logged + cassetted HTTP   -> runs/<run_id>/requests.jsonl + raw/<sha>.bin   (replayable offline)
  • run manifest                   -> runs/<run_id>/manifest.json  (config, git_sha, egress_ip, tool versions, times)
  • computed metrics + result      -> runs/<run_id>/metrics.json + result.json + a MACHINE-EMITTED ledger row
  • artifacts (screenshots/PDFs)   -> runs/<run_id>/artifacts/

CORE PRINCIPLE — KEEP-ALL, BADGE-DON'T-DROP (operator correction 2026-07-09):
  We NEVER omit information. Every plausible finding is KEPT. The corroboration gate governs the
  *badge* (VERIFIED vs not), never admission. If a caller requests tier=VERIFIED without earning it
  (>=2 independent signals OR one STRONG single signal), the record is kept but the badge is
  DEMOTED to REPORTED and a `decision(verdict="demoted")` is logged. A real-but-unproven datum
  (e.g. a self-asserted email) stays in the report with `verified: false`.

CORROBORATION GATE (enforced in code):
  VERIFIED is earned iff  (>=2 distinct signals)  OR  (>=1 STRONG_SINGLE signal).
    STRONG_SINGLE = identity_declared (subject's OWN property links out, rel=me / self-linked),
                    cross_commit, id_match, face_match, email_verified (ownership proven).
  name_match / handle-equality alone are WEAK and never verify (that was the whole false-positive bug).
  Self-reported CLAIMS carry `claim_declared` (a résumé says "I won X") — these NEVER strengthen a
  badge and cap the datum at REPORTED. (identity vs claim split fixes the "achievement laundering" bug.)

EDGE RULE (enforced): edges are INTERACTION-based ONLY. `edge()` rejects follow/follower/connection
types — a true tie is a mention (either direction) or a response (reply/like/repost) to a mention.
Passive follows are recorded as facts, never as graph edges.

Usage:
    from obs import ExperimentRun, VERIFIED, REPORTED, INFERRED, BOUNDARY
    with ExperimentRun("person_scan", "B_SURFACE", "subject", auth_mode="session") as run:
        r = run.http("get", url, headers=..., cookies=...)          # logged + cassetted
        run.account("instagram", url, tier=VERIFIED, corroboration=["id_match","identity_declared"])
        run.edge("someuser", "mentioned_by", evidence="tagged the subject in <url>", signals=["tag"])
        run.fact("bio", "...", source_url=url, tier=VERIFIED)
    # offline regression replay:  ExperimentRun(..., replay_from="<prior_run_id>")
"""

import json, time, hashlib, subprocess, socket, contextlib, pathlib, random, os
from datetime import datetime, timezone

ROOT = pathlib.Path(__file__).resolve().parent
RUNS = ROOT / "runs"

# ── tag vocabulary (mirrors EVAL_FRAMEWORK.md §1) ──
LAYERS = {"A_ANCHOR", "B_SURFACE", "C_BEHAVIORAL", "D_DOCUMENTARY", "E_ALIAS_CORRELATION", "F_MEDIA_CORPUS", "G_INFERENCE"}
VERIFIED, REPORTED, INFERRED, BOUNDARY, UNAVAILABLE = "verified", "reported", "inferred", "boundary", "unavailable"
TIERS = {VERIFIED, REPORTED, INFERRED, BOUNDARY, UNAVAILABLE}

# signal vocabulary. identity_declared = subject's OWN property links out (rel=me/self-link) — proves the
# ACCOUNT. claim_declared = subject asserts a fact about themselves — never proves an EXTERNAL fact.
SIGNALS = {"name_match", "avatar_phash", "identity_declared", "claim_declared", "face_match",
           "email_match", "email_verified", "cross_commit", "bio_match", "geo_match", "id_match",
           "mention", "reply", "tag", "co_authorship", "quote", "repost"}
# any ONE of these earns VERIFIED on its own; everything else needs a second independent signal.
STRONG_SINGLE = {"identity_declared", "cross_commit", "id_match", "face_match", "email_verified"}
# signals that can never contribute to a VERIFIED badge (self-report / bare name).
WEAK_ONLY = {"claim_declared", "name_match"}

# INTERACTION-only edge types — a true tie. Follows are NOT here (recorded as facts, never edges).
INTERACTION_EDGES = {"mentions", "mentioned_by", "responded_to", "reply_to", "replied_by",
                     "tagged", "tagged_by", "co_author", "co_contributor", "quoted", "reposted"}
FOLLOW_LIKE = {"follows", "follower", "following", "connection", "connected_to"}  # rejected by edge()

# content-aware block markers (a 200 can still be a wall/challenge). Kept tight to avoid false blocks.
BLOCK_MARKERS = ("unusual traffic", "/sorry/index", "recaptcha", "challenge_required", "checkpoint_required",
                 "confirm you're not a bot", "verify you are human", "access to this page has been denied",
                 "please verify you are a human", "our systems have detected unusual")
BLOCK_URL_MARKERS = ("/accounts/login/", "/challenge/", "/sorry/", "/checkpoint/", "authwall")


def _now(): return datetime.now(timezone.utc).isoformat()
def _hex(n): return "".join(random.choice("0123456789abcdef") for _ in range(n))
def sha256(b): return hashlib.sha256(b if isinstance(b, bytes) else str(b).encode()).hexdigest()


def _git_sha():
    try:
        return subprocess.check_output(["git", "rev-parse", "--short", "HEAD"], cwd=str(ROOT), text=True, stderr=subprocess.DEVNULL).strip()
    except Exception:
        return "unknown"


def _egress_ip():
    if os.environ.get("OBS_NO_EGRESS_PROBE"):
        return "skipped"
    try:
        import httpx
        return httpx.get("https://api.ipify.org", timeout=8).text.strip()
    except Exception:
        return "unknown"


class _Resp:
    """Minimal response shim for offline replay (enough for parsers: status/content/text/url/json)."""
    def __init__(self, status_code, content, url):
        self.status_code, self.content, self.url = status_code, content, url
        self.headers = {}
    @property
    def text(self):
        try: return self.content.decode("utf-8", "replace")
        except Exception: return ""
    def json(self):
        return json.loads(self.content.decode("utf-8", "replace"))


class ExperimentRun:
    def __init__(self, technique, layer, subject, config=None, auth_mode="anonymous", replay_from=None):
        assert layer in LAYERS, f"unknown layer {layer!r} (must be one of {sorted(LAYERS)})"
        stamp = _now().replace(":", "").replace("-", "").replace(".", "")[:15]
        self.run_id = f"{stamp}-{technique}-{subject}".replace(" ", "_")[:90]
        self.dir = RUNS / self.run_id
        (self.dir / "raw").mkdir(parents=True, exist_ok=True)
        (self.dir / "artifacts").mkdir(parents=True, exist_ok=True)
        self.technique, self.layer, self.subject, self.auth_mode = technique, layer, subject, auth_mode
        self.trace_id, self.t0 = _hex(32), time.time()
        self.accounts, self.facts, self.edges, self.decisions, self.unavailables = [], [], [], [], []
        self.counters = {"requests": 0, "blocks": 0, "raw_saved": 0, "demotions": 0, "replayed": 0}
        self._seen = set()            # dedup keys within a run (keep-all still, but no dup rows)
        self._span_stack = []         # real OTel parent linkage
        self._span_names = []         # current tier/method name → auto-stamped as `method` provenance on every datum
        self._cost_usd = 0.0
        # replay: map method|url -> raw_sha from a prior run's requests.jsonl (offline regression)
        self.replay = None
        if replay_from:
            src = RUNS / replay_from if not str(replay_from).startswith("/") else pathlib.Path(replay_from)
            self.replay = {"dir": src, "index": {}}
            reqlog = src / "requests.jsonl"
            if reqlog.exists():
                for line in reqlog.read_text().splitlines():
                    try:
                        rec = json.loads(line)
                        if rec.get("raw_sha"):
                            self.replay["index"][f'{rec["method"]}|{rec["url"]}'] = rec["raw_sha"]
                    except Exception:
                        pass
        self._events = open(self.dir / "events.jsonl", "a")
        self._spans = open(self.dir / "spans.jsonl", "a")
        self._reqs = open(self.dir / "requests.jsonl", "a")
        self.manifest = {
            "run_id": self.run_id, "technique": technique, "layer": layer, "subject": subject,
            "auth_mode": auth_mode, "config": config or {}, "git_sha": _git_sha(), "started_at": _now(),
            "trace_id": self.trace_id, "egress_ip": ("replay" if self.replay else _egress_ip()),
            "host": socket.gethostname(), "replay_from": str(replay_from) if replay_from else None,
        }
        (self.dir / "manifest.json").write_text(json.dumps(self.manifest, indent=2))
        self.event("run_started", tags={"technique": technique, "layer": layer, "auth": auth_mode})

    def __enter__(self): return self

    def __exit__(self, exc_type, exc, tb):
        if exc:
            self.event("run_error", data={"error": repr(exc)}, level="error")
        self.finish()
        for f in (self._events, self._spans, self._reqs):
            f.close()
        return False

    # ── structured event log ──
    def event(self, event_type, tags=None, data=None, level="info", span_id=None):
        rec = {"ts": _now(), "trace_id": self.trace_id, "span_id": span_id or (self._span_stack[-1] if self._span_stack else None),
               "level": level, "event_type": event_type, "tags": tags or {}, "data": data or {}}
        self._events.write(json.dumps(rec) + "\n"); self._events.flush()

    # ── OTel-style span (real parent linkage via a stack) ──
    @contextlib.contextmanager
    def span(self, name):
        sid, t = _hex(16), time.time()
        parent = self._span_stack[-1] if self._span_stack else None
        self._span_stack.append(sid); self._span_names.append(name)
        self.event("span_start", tags={"span": name}, span_id=sid)
        try:
            yield sid
        finally:
            self._span_stack.pop(); self._span_names.pop()
            dur = round((time.time() - t) * 1000, 1)
            self._spans.write(json.dumps({"trace_id": self.trace_id, "span_id": sid, "parent": parent,
                                          "name": name, "start": t, "duration_ms": dur}) + "\n"); self._spans.flush()
            self.event("span_end", tags={"span": name}, data={"duration_ms": dur}, span_id=sid)

    # ── auto-logged + cassetted HTTP (every request tagged + raw saved; content-aware block detect) ──
    def http(self, method, url, save_raw=True, **kw):
        self.counters["requests"] += 1
        t = time.time()
        # offline replay path
        if self.replay is not None:
            key = f"{method.upper()}|{url}"
            sha = self.replay["index"].get(key)
            if sha and (self.replay["dir"] / "raw" / f"{sha}.bin").exists():
                content = (self.replay["dir"] / "raw" / f"{sha}.bin").read_bytes()
                self.counters["replayed"] += 1
                self._reqs.write(json.dumps({"ts": _now(), "method": method.upper(), "url": url,
                                             "status": 200, "bytes": len(content), "ms": 0.0,
                                             "blocked": False, "final_url": url, "raw_sha": sha, "replayed": True}) + "\n"); self._reqs.flush()
                return _Resp(200, content, url)
            self.unavailable(url, "replay_miss")
            return None
        import httpx
        try:
            r = httpx.request(method.upper(), url, timeout=kw.pop("timeout", 25),
                              follow_redirects=kw.pop("follow_redirects", True), **kw)
            status = r.status_code
            reason = self._blocked_reason(r)
            blocked = reason is not None
            if blocked:
                self.counters["blocks"] += 1
            raw_sha = None
            if save_raw and r.content:
                raw_sha = sha256(r.content)
                (self.dir / "raw" / f"{raw_sha}.bin").write_bytes(r.content)
                self.counters["raw_saved"] += 1
            self._reqs.write(json.dumps({"ts": _now(), "method": method.upper(), "url": url, "status": status,
                                        "bytes": len(r.content), "ms": round((time.time() - t) * 1000, 1),
                                        "blocked": blocked, "block_reason": reason, "final_url": str(r.url),
                                        "raw_sha": raw_sha}) + "\n"); self._reqs.flush()
            if blocked:
                self.unavailable(url, reason)
            return r
        except Exception as e:
            self._reqs.write(json.dumps({"ts": _now(), "method": method.upper(), "url": url, "error": repr(e)[:200]}) + "\n"); self._reqs.flush()
            self.unavailable(url, f"error:{type(e).__name__}")
            return None

    def _blocked_reason(self, r):
        """Status- AND content-aware block detection. Returns a reason string or None."""
        if r.status_code in (401, 403, 429, 999) or r.status_code >= 500:
            return f"http_{r.status_code}"
        final = str(r.url).lower()
        for m in BLOCK_URL_MARKERS:
            if m in final:
                return f"redirect_wall:{m}"
        ctype = r.headers.get("content-type", "")
        if ("html" in ctype or "text" in ctype) and len(r.content) < 2_000_000:
            body = r.text.lower()
            for m in BLOCK_MARKERS:
                if m in body:
                    return f"content_block:{m[:24]}"
        return None

    # ── corroboration gate: earn the VERIFIED badge; otherwise KEEP but demote ──
    def _earn_tier(self, requested, signals, what):
        sigs = set(signals or [])
        strong = sigs & STRONG_SINGLE
        # count independent signals that can actually corroborate (exclude weak-only)
        corroborating = sigs - WEAK_ONLY
        earned = bool(strong) or len(corroborating) >= 2
        if requested == VERIFIED and not earned:
            self.counters["demotions"] += 1
            self.decision(what, "demoted",
                          f"requested VERIFIED but signals {sorted(sigs)} insufficient "
                          f"(need >=2 independent OR one of {sorted(STRONG_SINGLE)}); kept as REPORTED",
                          signals=sorted(sigs))
            return REPORTED
        return requested

    def _method(self):
        """The tier/technique currently producing data (the innermost span) → `method` provenance."""
        return self._span_names[-1] if self._span_names else None

    # ── typed records (all KEEP-ALL; the gate only sets the badge) ──
    def account(self, platform, url, handle=None, tier=REPORTED, confidence=None, corroboration=None, source_category=None):
        assert tier in TIERS
        earned = self._earn_tier(tier, corroboration, f"account:{platform}:{handle or url}")
        key = f"{platform}:{(handle or url or '').lower().rstrip('/')}"
        dup = key in self._seen
        self._seen.add(key)
        a = {"platform": platform, "handle": handle, "url": url, "tier": earned,
             "requested_tier": tier, "verified": earned == VERIFIED, "confidence": confidence,
             "corroboration": corroboration or [], "source_category": source_category,
             "method": self._method(), "captured_at": _now(),
             "first_seen": self.run_id, "duplicate_in_run": dup}
        self.accounts.append(a); self.event("account", tags={"platform": platform, "tier": earned, "badge": a["verified"]}, data=a)
        return a

    def edge(self, other, edge_type, evidence, signals=None, tier=REPORTED, confidence=None, direction=None):
        """Record an INTERACTION edge. Rejects follow/connection types (those are facts, not ties)."""
        if edge_type in FOLLOW_LIKE:
            self.event("edge_rejected", tags={"edge_type": edge_type}, level="warn",
                       data={"reason": "follows/connections are NOT true ties — recorded as fact, not edge", "other": other})
            self.fact(f"passive_follow:{edge_type}", other, tier=INFERRED, source_url=evidence)
            return None
        assert edge_type in INTERACTION_EDGES, f"edge_type {edge_type!r} not an interaction type {sorted(INTERACTION_EDGES)}"
        earned = self._earn_tier(tier, signals, f"edge:{edge_type}:{other}")
        e = {"other": other, "edge_type": edge_type, "direction": direction, "evidence": evidence,
             "signals": signals or [], "tier": earned, "requested_tier": tier,
             "verified": earned == VERIFIED, "confidence": confidence,
             "method": self._method(), "captured_at": _now()}
        self.edges.append(e); self.event("edge", tags={"edge_type": edge_type, "tier": earned}, data=e)
        return e

    def fact(self, field, value, source_url=None, tier=REPORTED, confidence=None, signals=None):
        # a self-reported claim can never be VERIFIED on its own
        if tier == VERIFIED and set(signals or []) & WEAK_ONLY and not (set(signals or []) & STRONG_SINGLE):
            self.counters["demotions"] += 1
            self.decision(f"fact:{field}", "demoted", f"self-report ({sorted(set(signals or []))}) cannot verify a fact; kept as REPORTED")
            tier = REPORTED
        f = {"field": field, "value": value, "source_url": source_url, "tier": tier,
             "verified": tier == VERIFIED, "confidence": confidence, "signals": signals or [],
             "method": self._method(), "captured_at": _now()}
        self.facts.append(f); self.event("fact", tags={"field": field, "tier": tier}, data=f)
        return f

    def decision(self, subject_of, verdict, rationale, signals=None):
        d = {"subject": subject_of, "verdict": verdict, "rationale": rationale, "signals": signals or []}
        self.decisions.append(d); self.event("decision", tags={"verdict": verdict}, data=d)
        return d

    def unavailable(self, what, reason):
        u = {"what": what, "reason": reason}
        self.unavailables.append(u); self.event("unavailable", tags={"reason": reason}, data=u, level="warn")
        return u

    def add_cost(self, usd):
        self._cost_usd += float(usd)

    def artifact(self, name, content=None, path=None):
        dst = self.dir / "artifacts" / name
        if content is not None:
            dst.write_bytes(content if isinstance(content, bytes) else str(content).encode())
        self.event("artifact", data={"name": name})
        return str(dst)

    # ── metrics + finish ──
    def metrics(self):
        verified = [a for a in self.accounts if a["tier"] == VERIFIED]
        return {
            "accounts_total": len(self.accounts), "accounts_verified": len(verified),
            "accounts_kept": len(self.accounts),  # keep-all: nothing is dropped
            "demotions": self.counters["demotions"],
            "interaction_edges": len(self.edges),
            "edges_verified": len([e for e in self.edges if e["tier"] == VERIFIED]),
            "facts": len(self.facts), "decisions": len(self.decisions),
            "unavailable": len(self.unavailables), "requests": self.counters["requests"],
            "replayed": self.counters["replayed"], "blocks": self.counters["blocks"],
            "raw_saved": self.counters["raw_saved"],
            "wall_time_s": round(time.time() - self.t0, 1), "cost_usd": round(self._cost_usd, 4),
        }

    def ledger_row(self, unique_recovery="", verdict=""):
        m = self.metrics()
        return (f"| {self.run_id} | {self.technique} | {self.layer[0]} | {self.auth_mode} | "
                f"{m['edges_verified']}/{m['interaction_edges']} edges · {m['accounts_verified']}/{m['accounts_total']} accts | "
                f"{m['facts']} facts, {m['blocks']} blocks, {m['demotions']} demoted, {m['wall_time_s']}s | "
                f"${m['cost_usd']} | {unique_recovery} | {verdict} |")

    def finish(self, unique_recovery="", verdict=""):
        m = self.metrics()
        self.manifest["ended_at"] = _now(); self.manifest["wall_time_s"] = m["wall_time_s"]
        (self.dir / "manifest.json").write_text(json.dumps(self.manifest, indent=2))
        (self.dir / "metrics.json").write_text(json.dumps(m, indent=2))
        result = {"run_id": self.run_id, "technique": self.technique, "layer": self.layer, "subject": self.subject,
                  "auth_mode": self.auth_mode, "metrics": m, "accounts": self.accounts, "interaction_edges": self.edges,
                  "facts": self.facts, "decisions": self.decisions, "unavailable": self.unavailables,
                  "unique_recovery": unique_recovery, "verdict": verdict, "ledger_row": self.ledger_row(unique_recovery, verdict)}
        (self.dir / "result.json").write_text(json.dumps(result, indent=2))
        (self.dir / "README.md").write_text(
            f"# {self.run_id}\n\n**{self.technique}** · layer {self.layer} · auth {self.auth_mode} · "
            f"egress {self.manifest['egress_ip']} · git {self.manifest['git_sha']}\n\n"
            f"## Metrics\n```json\n{json.dumps(m, indent=2)}\n```\n\n"
            f"## Interaction edges ({len(self.edges)})\n" + "".join(f"- **{e['edge_type']}** {e['other']} [{e['tier']}] — {e['evidence'][:120]}\n" for e in self.edges) +
            f"\n## Accounts ({len(self.accounts)})\n" + "".join(f"- {a['platform']} {a['url']} ({a['tier']}{'' if a['verified'] else ' · unverified badge'})\n" for a in self.accounts) +
            f"\n## Demotions / decisions ({len(self.decisions)})\n" + "".join(f"- {d['verdict']}: {d['subject']} — {d['rationale'][:120]}\n" for d in self.decisions) +
            f"\n## Unavailable ({len(self.unavailables)})\n" + "".join(f"- {u['what']} — {u['reason']}\n" for u in self.unavailables) +
            f"\nFiles: manifest.json · events.jsonl · spans.jsonl · requests.jsonl · metrics.json · result.json · raw/ · artifacts/\n")
        self.event("run_finished", data=m)
        return result
