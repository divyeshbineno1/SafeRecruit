//! Pure scan-lifecycle event value objects — the wire contract the SSE stream, the CLI recorder,
//! and the integration tests all consume ("the UI reflects processes"). These are PURE (serde only,
//! ordered payloads, no I/O): every timestamp comes from the injected [`Clock`](crate::Clock) and
//! every id from the [`IdGenerator`](crate::IdGenerator), so a fixed seed yields a byte-identical
//! transcript that backs the goldens.
//!
//! WIRE-CASING CONTRACT (pinned so P7's generated Zod matches byte-for-byte):
//!   - the discriminated-union tag is `kind` for BOTH [`ScanEvent`] AND [`ScanStopReason`] (never
//!     `type`); a `type`-tagged `ScanStopped` would be rejected by P7's `kind` discriminatedUnion;
//!   - variant tag VALUES stay PascalCase (`ScanStarted`, `PolicyGated`) via the serde default;
//!   - FIELD names are snake_case on the wire via the serde default (`scan_id`, `person_id`,
//!     `occurred_at`) — there is NO `rename_all`/camelCase;
//!   - [`PolicyProfile`](crate::PolicyProfile) already serializes lowercase (`dev`/`compliant`/`prod`).
//!
//! This is a NEW public value object. It does NOT redefine the frontier's [`StoppedReason`]
//! (`crate::frontier`), which is unchanged: [`ScanStopReason`] is a documented SUPERSET, mapped once
//! in `ScanService::run` (`AssociateExpansionGated { profile }` -> `PolicyGated { rail:
//! "associate_expansion", .. }`) plus two orchestration-only terminals the pure frontier cannot
//! express (`SourceUnavailable`, `Error`).

use crate::frontier::Depth;
use crate::identity::routing::MergeRouting;
use crate::ids::{PersonId, ReportId, ScanId, SourceId, TenantId};
use crate::policy_profile::PolicyProfile;
use crate::value::confidence::Confidence;
use crate::value::provenance::Timestamp;

/// A discovered neighbour as drawn on the graph: its (canonical) id plus whether it is a
/// drawn-but-unexpanded boundary node (`true`) or one the frontier will expand (`false`). The UI
/// draws a dashed stub for `boundary == true`; never a bare count.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NeighborRef {
    /// The neighbour node id (as discovered).
    pub person_id: PersonId,
    /// The canonical id it resolves to (== `person_id` when it is already canonical).
    pub canonical_id: PersonId,
    /// `true` = drawn-but-unexpanded (depth-capped or policy-gated); `false` = will be expanded.
    pub boundary: bool,
}

/// The event-level terminal reason — a SUPERSET of the frontier's [`StoppedReason`], produced once
/// in `ScanService::run`. Exhaustive and non-silent: there is no representable absent/None terminal.
/// The `kind` discriminator + snake_case fields match P7's consuming Zod union exactly.
///
/// [`StoppedReason`]: crate::frontier::StoppedReason
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind")]
pub enum ScanStopReason {
    /// The frontier drained naturally (boundary empty).
    Completed,
    /// The depth cap held boundary nodes back. `depth` is the configured max depth.
    DepthReached {
        /// The configured max depth.
        depth: Depth,
    },
    /// The budget was exhausted. `spent` is the exact count expanded; `budget` the configured cap.
    BudgetExhausted {
        /// The exact number of nodes expanded.
        spent: u32,
        /// The configured budget.
        budget: u32,
    },
    /// An enforcement rail gated further work. For P6 the only rail is `associate_expansion`.
    PolicyGated {
        /// The gating rail, e.g. `"associate_expansion"`.
        rail: String,
        /// The gating profile (self-describing terminal).
        profile: PolicyProfile,
        /// Human-readable detail (never PII).
        detail: String,
    },
    /// The only / all requested source(s) were unavailable so the scan could not proceed at all.
    /// A single unavailable datum leaves the scan `Completed` with an `unavailable` datum in the
    /// graph — "absence != clean" — and does NOT surface here.
    SourceUnavailable {
        /// The unavailable source.
        source: SourceId,
        /// The HTTP status, if the failure was an HTTP one.
        http_status: Option<u16>,
        /// A short, non-PII note.
        note: String,
    },
    /// An orchestration failure. Explicit; never a silent stop.
    Error {
        /// A stable error code.
        code: String,
    },
}

/// A single scan-lifecycle event. `#[serde(tag = "kind")]`: the wire form is
/// `{"kind":"NodeExpanded","scan_id":"...",...}`. Every variant carries `scan_id` + `occurred_at`
/// (one [`Clock`](crate::Clock) read) so the stream is uniformly timestamped and deterministic.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind")]
pub enum ScanEvent {
    /// The scan was accepted and started. Always exactly one, first.
    ScanStarted {
        /// The scan session id.
        scan_id: ScanId,
        /// The owning tenant.
        tenant_id: TenantId,
        /// The queried name.
        name: String,
        /// The configured max depth.
        depth: Depth,
        /// The requested sources.
        sources: Vec<SourceId>,
        /// The active policy profile (lowercase on the wire).
        profile: PolicyProfile,
        /// When it started.
        occurred_at: Timestamp,
    },
    /// A node was expanded; its discovered neighbours (with boundary flags) let the UI draw stubs.
    NodeExpanded {
        /// The scan session id.
        scan_id: ScanId,
        /// The expanded node.
        person_id: PersonId,
        /// Its canonical id.
        canonical_id: PersonId,
        /// Its depth from the seed.
        depth: Depth,
        /// The discovered neighbours (ready + boundary), deterministically ordered.
        neighbors: Vec<NeighborRef>,
        /// How many neighbours were discovered (== `neighbors.len()`).
        discovered_neighbors: u32,
        /// Nodes expanded so far (inclusive of this one).
        budget_spent: u32,
        /// The configured budget.
        budget_total: u32,
        /// When it was expanded.
        occurred_at: Timestamp,
    },
    /// A node's identity was resolved to a canonical id (drives bubble-collapse on `canonical_id`).
    PersonResolved {
        /// The scan session id.
        scan_id: ScanId,
        /// The resolved node (as discovered).
        person_id: PersonId,
        /// The canonical id it resolves to.
        canonical_id: PersonId,
        /// The resolution confidence.
        confidence: Confidence,
        /// How it was routed (reuses the domain identity-merge routing; `no_merge` == resolved to
        /// itself).
        via: MergeRouting,
        /// Ids that merged INTO `canonical_id` (empty when nothing merged).
        merged_from: Vec<PersonId>,
        /// When it resolved.
        occurred_at: Timestamp,
    },
    /// A rendered report version was persisted for a materialized person — the green-ring signal.
    /// `report_id` + `version` come from the persisted `report_version` row.
    ReportReady {
        /// The scan session id.
        scan_id: ScanId,
        /// The person the report is for.
        person_id: PersonId,
        /// The persisted report id.
        report_id: ReportId,
        /// The report version (monotonic per person per scan).
        version: u32,
        /// When it became ready.
        occurred_at: Timestamp,
    },
    /// The single terminal event. `expanded_count`/`depth_reached` back the "stopped@N" console line
    /// regardless of WHICH `reason` fired; `reason` is the exhaustive, non-silent terminal payload.
    ScanStopped {
        /// The scan session id.
        scan_id: ScanId,
        /// The exhaustive terminal reason.
        reason: ScanStopReason,
        /// The number of nodes expanded.
        expanded_count: u32,
        /// The deepest depth reached during the scan.
        depth_reached: Depth,
        /// When it stopped.
        occurred_at: Timestamp,
    },
}

impl ScanEvent {
    /// The SSE `event:` name (the PascalCase variant tag).
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            ScanEvent::ScanStarted { .. } => "ScanStarted",
            ScanEvent::NodeExpanded { .. } => "NodeExpanded",
            ScanEvent::PersonResolved { .. } => "PersonResolved",
            ScanEvent::ReportReady { .. } => "ReportReady",
            ScanEvent::ScanStopped { .. } => "ScanStopped",
        }
    }

    /// The scan this event belongs to (so the bus can key its per-scan buffer).
    #[must_use]
    pub fn scan_id(&self) -> ScanId {
        match self {
            ScanEvent::ScanStarted { scan_id, .. }
            | ScanEvent::NodeExpanded { scan_id, .. }
            | ScanEvent::PersonResolved { scan_id, .. }
            | ScanEvent::ReportReady { scan_id, .. }
            | ScanEvent::ScanStopped { scan_id, .. } => *scan_id,
        }
    }

    /// The single terminal event closes the stream.
    #[must_use]
    pub fn is_terminal(&self) -> bool {
        matches!(self, ScanEvent::ScanStopped { .. })
    }
}

impl std::fmt::Display for ScanEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.kind())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{PersonId, ScanId, TenantId};
    use crate::value::provenance::Timestamp;
    use proptest::prelude::*;
    use time::macros::datetime;

    fn ts() -> Timestamp {
        Timestamp::new(datetime!(2020-01-01 00:00:00 UTC))
    }

    fn pid(n: u128) -> PersonId {
        PersonId(uuid::Uuid::from_u128(n))
    }

    #[test]
    fn events_tag_on_kind_with_snake_case_fields() {
        let ev = ScanEvent::NodeExpanded {
            scan_id: ScanId(uuid::Uuid::from_u128(1)),
            person_id: pid(2),
            canonical_id: pid(2),
            depth: Depth(1),
            neighbors: vec![NeighborRef {
                person_id: pid(3),
                canonical_id: pid(3),
                boundary: true,
            }],
            discovered_neighbors: 1,
            budget_spent: 1,
            budget_total: 10,
            occurred_at: ts(),
        };
        let v: serde_json::Value = serde_json::to_value(&ev).unwrap();
        assert_eq!(v["kind"], "NodeExpanded");
        assert!(v.get("scan_id").is_some(), "fields are snake_case");
        assert!(v.get("discovered_neighbors").is_some());
        assert_eq!(v["neighbors"][0]["boundary"], true);
    }

    #[test]
    fn stop_reason_tags_on_kind_and_policy_gated_carries_rail() {
        let r = ScanStopReason::PolicyGated {
            rail: "associate_expansion".to_string(),
            profile: PolicyProfile::Compliant,
            detail: "gated".to_string(),
        };
        let v: serde_json::Value = serde_json::to_value(&r).unwrap();
        assert_eq!(v["kind"], "PolicyGated");
        assert_eq!(v["rail"], "associate_expansion");
        assert_eq!(
            v["profile"], "compliant",
            "PolicyProfile serializes lowercase"
        );
    }

    #[test]
    fn scan_started_profile_is_lowercase() {
        let ev = ScanEvent::ScanStarted {
            scan_id: ScanId(uuid::Uuid::from_u128(1)),
            tenant_id: TenantId(uuid::Uuid::from_u128(9)),
            name: "Ada".to_string(),
            depth: Depth(1),
            sources: vec![SourceId::new("public_web").unwrap()],
            profile: PolicyProfile::Dev,
            occurred_at: ts(),
        };
        let v = serde_json::to_value(&ev).unwrap();
        assert_eq!(v["profile"], "dev");
        assert_eq!(v["kind"], "ScanStarted");
    }

    #[test]
    fn all_six_stop_reasons_serialize_with_their_kind() {
        // The P7 SSE Zod is a `kind` discriminatedUnion over exactly these six; lock every tag.
        let cases: Vec<(ScanStopReason, &str)> = vec![
            (ScanStopReason::Completed, "Completed"),
            (
                ScanStopReason::DepthReached { depth: Depth(2) },
                "DepthReached",
            ),
            (
                ScanStopReason::BudgetExhausted {
                    spent: 3,
                    budget: 5,
                },
                "BudgetExhausted",
            ),
            (
                ScanStopReason::PolicyGated {
                    rail: "associate_expansion".to_string(),
                    profile: PolicyProfile::Compliant,
                    detail: "gated".to_string(),
                },
                "PolicyGated",
            ),
            (
                ScanStopReason::SourceUnavailable {
                    source: SourceId::new("public_web").unwrap(),
                    http_status: Some(503),
                    note: "down".to_string(),
                },
                "SourceUnavailable",
            ),
            (
                ScanStopReason::Error {
                    code: "orchestration".to_string(),
                },
                "Error",
            ),
        ];
        for (reason, kind) in cases {
            let v = serde_json::to_value(&reason).unwrap();
            assert_eq!(v["kind"], kind);
            // round-trips losslessly.
            let back: ScanStopReason = serde_json::from_value(v).unwrap();
            assert_eq!(back, reason);
        }
    }

    #[test]
    fn event_helpers_expose_kind_scan_id_and_terminal() {
        let sid = ScanId(uuid::Uuid::from_u128(0xABC));
        let variants = [
            (
                ScanEvent::ScanStarted {
                    scan_id: sid,
                    tenant_id: TenantId(uuid::Uuid::from_u128(1)),
                    name: "n".to_string(),
                    depth: Depth(0),
                    sources: vec![],
                    profile: PolicyProfile::Dev,
                    occurred_at: ts(),
                },
                "ScanStarted",
                false,
            ),
            (
                ScanEvent::PersonResolved {
                    scan_id: sid,
                    person_id: pid(2),
                    canonical_id: pid(2),
                    confidence: Confidence::certain(),
                    via: MergeRouting::NoMerge,
                    merged_from: vec![],
                    occurred_at: ts(),
                },
                "PersonResolved",
                false,
            ),
            (
                ScanEvent::ScanStopped {
                    scan_id: sid,
                    reason: ScanStopReason::Completed,
                    expanded_count: 0,
                    depth_reached: Depth(0),
                    occurred_at: ts(),
                },
                "ScanStopped",
                true,
            ),
        ];
        for (ev, kind, terminal) in variants {
            assert_eq!(ev.kind(), kind);
            assert_eq!(ev.to_string(), kind, "Display == kind (SSE event name)");
            assert_eq!(ev.scan_id(), sid);
            assert_eq!(ev.is_terminal(), terminal);
        }
    }

    proptest! {
        /// Every event round-trips through JSON unchanged (serde is total + lossless).
        #[test]
        fn scan_event_json_round_trip(n in 0u32..5, spent in 0u32..100, total in 0u32..100) {
            let ev = match n {
                0 => ScanEvent::ScanStarted {
                    scan_id: ScanId(uuid::Uuid::from_u128(1)), tenant_id: TenantId(uuid::Uuid::from_u128(2)),
                    name: "n".to_string(), depth: Depth(1), sources: vec![], profile: PolicyProfile::Dev,
                    occurred_at: ts(),
                },
                1 => ScanEvent::NodeExpanded {
                    scan_id: ScanId(uuid::Uuid::from_u128(1)), person_id: pid(2), canonical_id: pid(2),
                    depth: Depth(0), neighbors: vec![], discovered_neighbors: 0,
                    budget_spent: spent, budget_total: total, occurred_at: ts(),
                },
                2 => ScanEvent::PersonResolved {
                    scan_id: ScanId(uuid::Uuid::from_u128(1)), person_id: pid(2), canonical_id: pid(2),
                    confidence: Confidence::certain(), via: MergeRouting::NoMerge, merged_from: vec![],
                    occurred_at: ts(),
                },
                3 => ScanEvent::ReportReady {
                    scan_id: ScanId(uuid::Uuid::from_u128(1)), person_id: pid(2),
                    report_id: ReportId(uuid::Uuid::from_u128(7)), version: 1, occurred_at: ts(),
                },
                _ => ScanEvent::ScanStopped {
                    scan_id: ScanId(uuid::Uuid::from_u128(1)),
                    reason: ScanStopReason::BudgetExhausted { spent, budget: total },
                    expanded_count: spent, depth_reached: Depth(1), occurred_at: ts(),
                },
            };
            let bytes = serde_json::to_vec(&ev).unwrap();
            let back: ScanEvent = serde_json::from_slice(&bytes).unwrap();
            prop_assert_eq!(ev, back);
        }
    }
}
