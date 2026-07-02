//! Golden snapshots. The per-profile rail snapshots document exactly what is on/off before any
//! feature exists; the empty-graph snapshot locks the canonical serialization. CI runs these under
//! `INSTA_UPDATE=no` + `--unreferenced=reject`.

use application::{PolicyGate, ProfileGate, RailSettings, RecordingSeams};

#[derive(serde::Serialize)]
struct RailsView<'a> {
    profile: &'static str,
    rails: &'a RailSettings,
    recording: &'a RecordingSeams,
}

#[test]
fn policy_rails_dev() {
    let g = ProfileGate::dev();
    insta::assert_json_snapshot!(
        "policy_rails__dev",
        RailsView {
            profile: "dev",
            rails: g.rails(),
            recording: g.recording()
        }
    );
}

#[test]
fn policy_rails_compliant() {
    let g = ProfileGate::compliant();
    insta::assert_json_snapshot!(
        "policy_rails__compliant",
        RailsView {
            profile: "compliant",
            rails: g.rails(),
            recording: g.recording()
        }
    );
}

#[test]
fn policy_rails_prod() {
    let g = ProfileGate::prod();
    insta::assert_json_snapshot!(
        "policy_rails__prod",
        RailsView {
            profile: "prod",
            rails: g.rails(),
            recording: g.recording()
        }
    );
}

#[test]
fn empty_graph_canonical() {
    let clock = testkit::TestClock::fixed(time::macros::datetime!(2020-01-01 00:00:00 UTC));
    let ids = testkit::SeqIdGenerator::starting_at(1_577_836_800_000, 0);
    let snap = domain::GraphSnapshot::empty(&clock, &ids);
    insta::assert_json_snapshot!("empty_graph_canonical", snap);
}
