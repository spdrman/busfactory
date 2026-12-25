//! #283 from the command line: `route plan --dry-run`, `route diff`, `route manifest` and
//! `route export`, and the refusals that keep a plan-only or invalid route from starting.

mod common;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

use busfactory_testkit::xdg_temp;
use common::{busfactory, command, ndjson, stderr};
use serde_json::Value;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Copies a fixture into the project's routes directory under `name`.
fn install(home: &Path, fixture: &str, name: &str) -> PathBuf {
    let dir = home.join("proj/.busfactory/routes");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.toml"));
    fs::copy(root().join(fixture), &path).unwrap();
    path
}

fn json_of(out: &Output) -> Value {
    serde_json::from_str(&stdout(out))
        .unwrap_or_else(|e| panic!("{e}: {}\n{}", stdout(out), stderr(out)))
}

#[test]
fn plan_dry_run_prints_the_same_plan_every_time() {
    let home = xdg_temp();
    let h = home.path();
    install(
        h,
        "fixtures/routes/graph/repo-review.toml",
        "repo-review",
    );
    let one = busfactory(
        h,
        &["--json", "route", "plan", "repo-review", "--dry-run"],
    );
    assert_eq!(one.status.code(), Some(0), "{}", stderr(&one));
    let two = busfactory(
        h,
        &["--json", "route", "plan", "repo-review", "--dry-run"],
    );
    assert_eq!(one.stdout, two.stdout);
    let plan = json_of(&one);
    assert_eq!(plan["kind"], "busfactory.route.plan");
    assert!(plan["plan_hash"].as_str().unwrap().starts_with("sha256:"));
    // A path works as well as a name, and gives the same plan.
    let by_path = busfactory(
        h,
        &[
            "--json",
            "route",
            "plan",
            ".busfactory/routes/repo-review.toml",
            "--dry-run",
        ],
    );
    assert_eq!(json_of(&by_path)["plan_hash"], plan["plan_hash"]);
    // The text form says what a person needs: each stop, what it runs on, and how it would run.
    let text = busfactory(h, &["route", "plan", "repo-review", "--dry-run"]);
    assert_eq!(text.status.code(), Some(0), "{}", stderr(&text));
    let shown = stdout(&text);
    for want in [
        "lead",
        "search",
        "audit",
        "cli.claude",
        "native",
        "plan_hash",
        "on the scheduler",
    ] {
        assert!(shown.contains(want), "{want} missing from:\n{shown}");
    }
}

#[test]
fn plan_without_dry_run_is_a_usage_error_and_starts_nothing() {
    let home = xdg_temp();
    let h = home.path();
    install(h, "crates/busfactory-core/assets/routes/fix.toml", "fix");
    let out = busfactory(h, &["route", "plan", "fix"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("--dry-run"), "{}", stderr(&out));
    assert!(!h.join("proj/.busfactory/sessions").exists());
}

#[test]
fn an_invalid_route_gets_no_plan_and_exits_12() {
    let home = xdg_temp();
    let h = home.path();
    install(h, "fixtures/routes/graph-invalid/cycle.toml", "cycle");
    let out = busfactory(h, &["--json", "route", "plan", "cycle", "--dry-run"]);
    assert_eq!(out.status.code(), Some(12), "{}", stderr(&out));
    let report = json_of(&out);
    assert_eq!(report["ok"], false);
    assert!(
        report["errors"][0]["message"]
            .as_str()
            .unwrap()
            .contains("cycle"),
        "{report}"
    );
    assert!(report.get("plan_hash").is_none());
    // A missing capability is a static error too, and `validate` says the same.
    let dir = h.join("proj/.busfactory/routes");
    fs::write(
        dir.join("weak.toml"),
        "[[stop]]\nagent = \"explore\"\nrequires = [\"shell\"]\nprompt = \"p\"\n",
    )
    .unwrap();
    for args in [
        &["--json", "route", "plan", "weak", "--dry-run"][..],
        &["--json", "route", "validate", "weak"],
    ] {
        let out = busfactory(h, args);
        assert_eq!(out.status.code(), Some(12), "{args:?}: {}", stderr(&out));
        assert!(
            stdout(&out).contains("requires shell"),
            "{args:?}: {}",
            stdout(&out)
        );
    }
}

#[test]
fn a_locked_plan_catches_prompt_drift_with_exit_13() {
    let home = xdg_temp();
    let h = home.path();
    let path = install(h, "fixtures/routes/graph/fan-out.toml", "fan-out");
    let plan = busfactory(h, &["--json", "route", "plan", "fan-out", "--dry-run"]);
    let lock = h.join("fan-out.plan.json");
    fs::write(&lock, &plan.stdout).unwrap();
    let same = command(h)
        .args(["route", "plan", "fan-out", "--dry-run", "--locked"])
        .arg(&lock)
        .output()
        .unwrap();
    assert_eq!(same.status.code(), Some(0), "{}", stderr(&same));
    let text = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        text.replace("Find the tests this plan touches", "Find all tests"),
    )
    .unwrap();
    let drift = command(h)
        .args(["route", "plan", "fan-out", "--dry-run", "--locked"])
        .arg(&lock)
        .output()
        .unwrap();
    assert_eq!(drift.status.code(), Some(13), "{}", stderr(&drift));
    assert!(
        stdout(&drift).contains("stops.tests.prompt.sha256"),
        "{}",
        stdout(&drift)
    );
}

#[test]
fn route_diff_names_what_changed_between_two_revisions() {
    let home = xdg_temp();
    let h = home.path();
    let a = install(h, "fixtures/routes/graph/fan-out.toml", "a");
    let b = h.join("proj/.busfactory/routes/b.toml");
    let text = fs::read_to_string(&a).unwrap();
    fs::write(
        &b,
        text.replace("max_parallel = 2", "max_parallel = 3")
            .replace("revision = \"2\"", "revision = \"3\""),
    )
    .unwrap();
    let out = busfactory(h, &["--json", "route", "diff", "a", "b"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let report = json_of(&out);
    assert_eq!(report["same"], false);
    let paths: Vec<&str> = report["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["path"].as_str().unwrap())
        .collect();
    assert!(paths.contains(&"envelope.max_parallel"), "{paths:?}");
    assert!(paths.contains(&"route.revision"), "{paths:?}");
    assert!(
        !paths.iter().any(|p| p.contains(".prompt.")),
        "no prompt changed: {paths:?}"
    );
    // A saved plan is a side too.
    let saved = h.join("a.plan.json");
    fs::write(
        &saved,
        busfactory(h, &["--json", "route", "plan", "a", "--dry-run"]).stdout,
    )
    .unwrap();
    let out = command(h)
        .args(["--json", "route", "diff"])
        .arg(&saved)
        .arg("a")
        .output()
        .unwrap();
    assert_eq!(json_of(&out)["same"], true, "{}", stdout(&out));
    let human = busfactory(h, &["route", "diff", "a", "b"]);
    assert!(
        stdout(&human).contains("envelope.max_parallel: 2 -> 3"),
        "{}",
        stdout(&human)
    );
}

#[test]
fn a_saved_plan_from_an_older_release_is_refused_and_left_as_it_was_763() {
    let home = xdg_temp();
    let h = home.path();
    install(
        h,
        "fixtures/routes/graph/repo-review.toml",
        "repo-review",
    );
    let mut plan = json_of(&busfactory(
        h,
        &["--json", "route", "plan", "repo-review", "--dry-run"],
    ));
    plan["manifest_version"] = 1.into();
    plan["compiler"] = "busfactory-route-compiler/1".into();
    let saved = h.join("old.plan.json");
    fs::write(&saved, plan.to_string()).unwrap();
    let before = fs::read(&saved).unwrap();
    let out = command(h)
        .args(["--json", "route", "diff"])
        .arg(&saved)
        .arg("repo-review")
        .output()
        .unwrap();
    assert_ne!(out.status.code(), Some(0));
    let said = format!(
        "{} was written by an older release and can't be continued",
        saved.display()
    );
    assert!(stderr(&out).contains(&said), "{}", stderr(&out));
    assert_eq!(fs::read(&saved).unwrap(), before);
}

#[test]
fn route_manifest_pins_the_input_by_hash_and_marks_what_is_unknown() {
    let home = xdg_temp();
    let h = home.path();
    install(
        h,
        "fixtures/routes/graph/repo-review.toml",
        "repo-review",
    );
    let mut child = command(h)
        .args(["route", "manifest", "repo-review", "--input", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"review PR 17 with a secret plan")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let m = json_of(&out);
    assert_eq!(m["kind"], "busfactory.run-manifest");
    assert_eq!(m["task_input"]["bytes"]["value"], 31);
    assert!(!stdout(&out).contains("secret plan"));
    assert!(m["busfactory"]["version"]["value"].as_str().is_some());
    assert!(m["execution"]["started_at"]["unknown"].as_str().is_some());
    // The project is not a git repository, and the manifest says so instead of guessing.
    assert!(
        m["repository"]["base_commit"]["unknown"].as_str().is_some(),
        "{}",
        m["repository"]
    );
}

#[test]
fn route_export_previews_and_writes_only_with_the_hash_it_showed() {
    let home = xdg_temp();
    let h = home.path();
    install(
        h,
        "fixtures/routes/graph/repo-review.toml",
        "repo-review",
    );
    let preview = busfactory(h, &["--json", "route", "export", "repo-review"]);
    assert_eq!(preview.status.code(), Some(0), "{}", stderr(&preview));
    let shown = json_of(&preview);
    assert!(
        shown["diff"].as_str().unwrap().contains("+++ search.md"),
        "{shown}"
    );
    let target = h.join("proj/.claude/agents/search.md");
    assert!(!target.exists(), "a preview writes nothing");
    let wrong = busfactory(
        h,
        &["route", "export", "repo-review", "--apply", "sha256:abc"],
    );
    assert_eq!(wrong.status.code(), Some(2), "{}", stderr(&wrong));
    assert!(!target.exists());
    let hash = shown["hash"].as_str().unwrap();
    let apply = busfactory(h, &["route", "export", "repo-review", "--apply", hash]);
    assert_eq!(apply.status.code(), Some(0), "{}", stderr(&apply));
    assert!(fs::read_to_string(&target)
        .unwrap()
        .starts_with("---\nname: search\n"));
}

#[test]
fn a_route_file_that_is_not_utf8_or_is_huge_is_refused_without_a_panic() {
    let home = xdg_temp();
    let h = home.path();
    let dir = h.join("proj/.busfactory/routes");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("bin.toml"),
        b"[[stop]]\nagent = \"plan\"\nprompt = \"\xff\xfe\"\n",
    )
    .unwrap();
    let mut big = String::new();
    while big.len() <= 1024 * 1024 {
        big.push_str(
            "[[stop]]\nagent = \"plan\"\nprompt = \"a long enough prompt to fill a megabyte\"\n",
        );
    }
    fs::write(dir.join("big.toml"), big).unwrap();
    for name in ["bin", "big"] {
        for sub in [
            &["route", "plan", name, "--dry-run"][..],
            &["route", "manifest", name],
            &["route", "export", name],
        ] {
            let out = busfactory(h, sub);
            assert_eq!(out.status.code(), Some(2), "{sub:?}: {}", stderr(&out));
            assert!(
                !stderr(&out).contains("panicked"),
                "{sub:?}: {}",
                stderr(&out)
            );
        }
    }
}

/// What neither the chain runner nor the scheduler's host (#427) can run starts nothing.
#[test]
fn running_a_route_with_no_host_is_refused_before_anything_starts() {
    let home = xdg_temp();
    let h = home.path();
    let dir = h.join("proj/.busfactory/routes");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("fan-out.toml"),
        "[[stop]]\nagent = \"explore\"\nruntime = \"openrouter\"\nprompt = \"{{input}}\"\n",
    )
    .unwrap();
    let script = h.join("s.ron");
    fs::write(&script, "[Text(\"should not be asked\"), Stop(EndTurn)]").unwrap();
    let out = command(h)
        .args([
            "--json",
            "route",
            "run",
            "fan-out",
            "add a flag",
            "--script",
        ])
        .arg(&script)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("openrouter") && stderr(&out).contains("nothing was started"),
        "{}",
        stderr(&out)
    );
    assert!(
        ndjson(&out).iter().all(|l| l["type"] != "ShiftStarted"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn validate_accepts_the_graph_fixtures_and_warns_about_the_experimental_runtime() {
    let home = xdg_temp();
    let h = home.path();
    install(
        h,
        "fixtures/routes/graph/repo-review.toml",
        "repo-review",
    );
    install(h, "fixtures/routes/graph/fan-out.toml", "fan-out");
    let out = busfactory(h, &["--json", "route", "validate"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}\n{}",
        stdout(&out),
        stderr(&out)
    );
    let report = json_of(&out);
    assert_eq!(report["ok"], true);
    let warned: Vec<&str> = report["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["message"].as_str().unwrap())
        .collect();
    assert!(
        warned
            .iter()
            .any(|w| w.contains("cli.claude") && w.contains("experimental")),
        "{warned:?}"
    );
}

// Combined with #271: the human plan and diff go through the same cleaner as `route show`, and a
// name finds a route that only exists inside a `.busfactory` bundle.
#[test]
fn plan_and_diff_print_no_escape_sequences_and_a_bundled_name_plans() {
    let home = xdg_temp();
    let h = home.path();
    let dir = h.join("proj/.busfactory/routes");
    fs::create_dir_all(&dir).unwrap();
    let esc = "name = \"esc\"\ndescription = \"d\"\n\n[[stop]]\nagent = \"explore\"\nprompt = \"look \\u001b[2J{{input}}\"\n\n[[stop]]\nagent = \"plan\"\nprompt = \"{{prev.summary}}\"\ngate = \"printf '\\u001b]0;owned\\u0007'; exit 0\"\n";
    fs::write(dir.join("esc.toml"), esc).unwrap();
    fs::copy(
        root().join("crates/busfactory-core/assets/routes/fix.toml"),
        dir.join("fix.toml"),
    )
    .unwrap();
    for args in [
        &["route", "plan", "esc", "--dry-run"][..],
        &["route", "diff", "esc", "fix"][..],
    ] {
        let out = busfactory(h, args);
        let all = format!("{}{}", stdout(&out), stderr(&out));
        assert!(
            !all.contains('\u{1b}') && !all.contains('\u{7}'),
            "{args:?}: {all:?}"
        );
    }
    // Pack `fix` into a bundle and remove the loose file: `plan fix` reads it from the bundle.
    let packed = busfactory(
        h,
        &[
            "route",
            "pack",
            "fix",
            "-o",
            ".busfactory/routes/kit.busfactory",
        ],
    );
    assert_eq!(packed.status.code(), Some(0), "{}", stderr(&packed));
    fs::remove_file(dir.join("fix.toml")).unwrap();
    let plan = busfactory(h, &["--json", "route", "plan", "fix", "--dry-run"]);
    assert_eq!(plan.status.code(), Some(0), "{}", stderr(&plan));
    assert_eq!(json_of(&plan)["route"]["name"], "fix");
}

// #353: an attached stop is in the plan like any other, and a run that has no attached session to
// give it to starts nothing.
#[test]
fn an_attached_stop_plans_and_a_headless_run_refuses_it_before_anything_starts() {
    let home = xdg_temp();
    let h = home.path();
    install(
        h,
        "fixtures/routes/attached/review-attached.toml",
        "review-attached",
    );
    let text = busfactory(h, &["route", "plan", "review-attached", "--dry-run"]);
    assert_eq!(text.status.code(), Some(0), "{}", stderr(&text));
    let shown = stdout(&text);
    for want in [
        "attached",
        "the attached session",
        "next_stop",
        "runs now: yes",
    ] {
        assert!(shown.contains(want), "{want} missing from:\n{shown}");
    }
    let plan = json_of(&busfactory(
        h,
        &["--json", "route", "plan", "review-attached", "--dry-run"],
    ));
    assert_eq!(plan["stops"][1]["runtime"], "attached");
    assert_eq!(plan["stops"][1]["invocation"]["kind"], "attached_session");
    assert_eq!(
        plan["connections"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "data")
            .count(),
        2
    );

    let script = h.join("s.ron");
    fs::write(&script, "[Text(\"should not be asked\"), Stop(EndTurn)]").unwrap();
    let out = command(h)
        .args([
            "--json",
            "route",
            "run",
            "review-attached",
            "check it",
            "--script",
        ])
        .arg(&script)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("--control-attach"),
        "{}",
        stderr(&out)
    );
}

/// #288: the text dry run shows what the scheduler would do: Jev's pick per stop, the connections, what a
/// run would ask a person for, the artifact contract and the waves under max_parallel.
#[test]
fn the_text_dry_run_shows_the_schedule_288() {
    let home = xdg_temp();
    let h = home.path();
    install(h, "fixtures/routes/graph/fan-out.toml", "fan-out");
    let out = busfactory(h, &["route", "plan", "fan-out", "--dry-run"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let shown = stdout(&out);
    for want in [
        "timetable (policy ",
        "connections: code when plan.completed && plan.artifact_valid",
        "asks: approval:repo_write, approval:shell",
        "transfers: transfer:code->build, transfer:tests->build",
        "artifact: json",
        "waves (max_parallel 2): [plan] [code, tests] [build]",
    ] {
        assert!(shown.contains(want), "{want} missing from:\n{shown}");
    }
}

/// A chain's `on_fail` reruns stops, shell access included (D-427), so the preview says which.
#[test]
fn plan_dry_run_names_the_stops_a_declared_retry_reruns_and_marks_side_effects() {
    let home = xdg_temp();
    let h = home.path();
    let dir = h.join("proj/.busfactory/routes");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("again.toml"),
        "[[stop]]\nagent = \"explore\"\nprompt = \"look at {{input}}\"\n\n\
         [[stop]]\nagent = \"general\"\nprompt = \"fix it\"\non_fail = \"retry:2\"\n",
    )
    .unwrap();
    let out = busfactory(h, &["route", "plan", "again", "--dry-run"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let shown = stdout(&out);
    assert!(
        shown.contains(
            "retry: if general fails, explore, general (side effects) run again, up to 2 times"
        ),
        "{shown}"
    );
}
