//! Unit tests for the handler-purity arch-check (synthetic sources) + the real-adapter gate.

use xtask::handler_purity::{EXEMPT, FORBIDDEN, check_dir, strip_comments_and_strings, violations};

#[test]
fn a_frontier_reference_in_code_is_a_violation() {
    let src = r"
        use domain::ScanFrontier;
        pub async fn get_graph() { let mut f = ScanFrontier::new(cfg, root); f.record_expansion(n, vec![], &p); }
    ";
    let found = violations(src);
    assert!(found.contains(&"ScanFrontier".to_string()), "{found:?}");
    assert!(found.contains(&"record_expansion".to_string()), "{found:?}");
}

#[test]
fn a_policy_gate_or_renderer_reference_is_a_violation() {
    let src = "fn h(app: &AppState) { let g = render_graph_contract(&view); app.gate.profile(); }\nuse application::PolicyGate;";
    let found = violations(src);
    assert!(
        found.contains(&"render_graph_contract".to_string()),
        "{found:?}"
    );
    assert!(found.contains(&"PolicyGate".to_string()), "{found:?}");
}

#[test]
fn a_state_field_typed_as_machinery_is_a_violation() {
    // The AppState-field bypass: the machinery is caught at its type declaration.
    let src = "pub struct AppState { pub gate: Arc<dyn PolicyGate>, pub repo: Arc<dyn ScanRepo> }";
    let found = violations(src);
    assert!(found.contains(&"PolicyGate".to_string()), "{found:?}");
    assert!(found.contains(&"ScanRepo".to_string()), "{found:?}");
}

#[test]
fn orchestration_entry_points_are_violations() {
    let src = "async fn h() { let r = run_scan(&connectors, &q, &ctx, 5).await; }";
    assert_eq!(violations(src), vec!["run_scan".to_string()]);
}

#[test]
fn comments_and_strings_never_trip_the_check() {
    let src = r#"
        //! No frontier/policy decisions here; those live in ScanService/PolicyGate.
        /* ScanFrontier is documented in the domain: record_expansion / StoppedReason */
        fn ok() { let s = "render_graph_contract PolicyGate ScanRepo"; let _ = s; }
    "#;
    assert!(violations(src).is_empty(), "{:?}", violations(src));
}

#[test]
fn nested_block_comments_are_fully_stripped() {
    // Rust block comments nest; the outer tail must not be scanned as code.
    let src = "/* outer /* inner */ PolicyGate still-a-comment */ fn ok() {}";
    assert!(violations(src).is_empty(), "{:?}", violations(src));
}

#[test]
fn raw_strings_do_not_swallow_following_code() {
    // A raw string ending in a backslash has NO escape semantics — the code after it is scanned.
    let src = r####"fn f() { let p = r"C:\"; use application::PolicyGate; let q = r#"quote " inside"#; ScanRepo::x(); }"####;
    let found = violations(src);
    assert!(found.contains(&"PolicyGate".to_string()), "{found:?}");
    assert!(found.contains(&"ScanRepo".to_string()), "{found:?}");
    // ...and raw-string CONTENT is never scanned.
    let src2 = r###"fn ok() { let s = r#"PolicyGate ScanFrontier"#; }"###;
    assert!(violations(src2).is_empty(), "{:?}", violations(src2));
}

#[test]
fn identifier_boundaries_are_respected() {
    // Longer identifiers that merely CONTAIN a forbidden token are not violations.
    let src = "fn f(x: MyScanRepoLike, y: frontier_free_zone) {}";
    assert!(violations(src).is_empty(), "{:?}", violations(src));
    // ...but the bare token is.
    let src2 = "fn f(x: &dyn ScanRepo) {}";
    assert_eq!(violations(src2), vec!["ScanRepo".to_string()]);
}

#[test]
fn stripping_keeps_code_and_drops_prose() {
    let src = "let a = 1; // frontier\nlet b = \"PolicyGate\"; 'x'; &'static str";
    let stripped = strip_comments_and_strings(src);
    assert!(stripped.contains("let a = 1;"));
    assert!(!stripped.contains("frontier"));
    assert!(!stripped.contains("PolicyGate"));
    assert!(
        stripped.contains("'static"),
        "lifetimes survive: {stripped}"
    );
}

#[test]
fn the_real_inbound_api_adapter_is_clean() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf();
    let found = check_dir(&root).expect("adapter sources readable");
    assert!(
        found.is_empty(),
        "the HTTP adapter references forbidden identifiers {found:?} — it is a thin ACL; move the logic into ScanService/PolicyGate"
    );
}

#[test]
fn the_forbidden_list_is_nonempty_and_deduped() {
    let mut sorted: Vec<&str> = FORBIDDEN.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), FORBIDDEN.len(), "duplicate forbidden tokens");
    assert!(FORBIDDEN.len() >= 10);
}

#[test]
fn every_exemption_carries_a_reason() {
    for (file, reason) in EXEMPT {
        assert!(file.ends_with(".rs"), "{file}");
        assert!(!reason.trim().is_empty(), "{file} has no justification");
    }
    assert!(EXEMPT.len() <= 2, "exemptions must stay rare");
}
