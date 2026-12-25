use busfactory_trace::view::{self, Filter, Recorded};

fn run_with_only_attached_stops() -> (tempfile::TempDir, std::path::PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("run-01A");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("attached.json"),
        r#"[{"stop":"look","driver":"explore","state":"done","telemetry":"tool calls 2, tokens 7 in, 3 out, cost not reported"},
            {"stop":"write","driver":"plan","state":"done","telemetry":"tool calls not reported, tokens not reported, cost not reported"}]"#,
    )
    .unwrap();
    (root, dir)
}

#[test]
fn inspect_lists_each_attached_stop_with_its_telemetry_line() {
    let (_root, dir) = run_with_only_attached_stops();
    let rec = Recorded::load(&dir).unwrap();
    let text = view::graph(&rec, "run-01A") + &view::timeline(&rec, &Filter::default());
    assert!(text.contains("attached stops"), "{text}");
    assert!(
        text.contains("look (explore) done: tool calls 2, tokens 7 in, 3 out, cost not reported"),
        "{text}"
    );
    assert!(
        text.contains(
            "write (plan) done: tool calls not reported, tokens not reported, cost not reported"
        ),
        "{text}"
    );
}

#[test]
fn a_run_with_only_attached_stops_is_in_the_fleet_and_resolves() {
    let (root, _dir) = run_with_only_attached_stops();
    let rows = view::fleet(root.path());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "run-01A");
    assert!(view::resolve(root.path(), "run-01").is_ok());
}

#[test]
fn a_bad_sidecar_is_ignored_and_a_trace_without_one_prints_no_section() {
    let (_root, dir) = run_with_only_attached_stops();
    std::fs::write(dir.join("attached.json"), "not json").unwrap();
    let rec = Recorded::load(&dir).unwrap();
    assert!(!view::graph(&rec, "run-01A").contains("attached stops"));
}
