mod common;

use busfactory_testkit::xdg_temp;
use serde_json::Value;

fn run(home: &std::path::Path, args: &[&str]) -> (i32, String, String) {
    let out = common::busfactory(home, args);
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn project(home: &std::path::Path) {
    let cases = home.join("proj/.busfactory/evals/explore");
    std::fs::create_dir_all(&cases).unwrap();
    std::fs::write(
        cases.join("one.toml"),
        "prompt = \"map\"\ndone_when = \"true\"\n",
    )
    .unwrap();
}

fn plan(home: &std::path::Path) -> Value {
    let (code, out, err) = run(home, &["--json", "driver", "eval", "explore", "--plan"]);
    assert_eq!(code, 0, "{err}");
    serde_json::from_str(&out).unwrap()
}

#[test]
fn a_plan_names_the_driver_where_it_comes_from_and_a_fingerprint_that_follows_what_resolves_818g() {
    let home = xdg_temp();
    project(home.path());
    let first = plan(home.path());
    assert_eq!(first["built_in"], true, "{first}");
    assert_eq!(first["cases"][0]["done_when"], "true");
    assert_eq!(plan(home.path())["fingerprint"], first["fingerprint"]);
    let file = home.path().join("proj/.busfactory/drivers/explore.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "---\nname: explore\ndescription: mine\n---\nbody\n").unwrap();
    let second = plan(home.path());
    assert_eq!(second["built_in"], false, "{second}");
    assert_ne!(second["fingerprint"], first["fingerprint"]);
}

#[test]
fn an_eval_expecting_another_fingerprint_runs_nothing_and_says_what_changed_818g() {
    let home = xdg_temp();
    project(home.path());
    let shown = plan(home.path())["fingerprint"]
        .as_str()
        .unwrap()
        .to_owned();
    let cases = home.path().join("proj/.busfactory/evals/explore/one.toml");
    std::fs::write(&cases, "prompt = \"map\"\ndone_when = \"false\"\n").unwrap();
    let (code, out, err) = run(
        home.path(),
        &["--json", "driver", "eval", "explore", "--expect", &shown],
    );
    assert_ne!(code, 0, "{out}");
    assert!(
        err.contains("changed since you approved") && err.contains("eval cases"),
        "{err}"
    );
    assert!(
        !err.contains("the driver definition") && !err.contains("the config"),
        "{err}"
    );
    assert!(out.trim().is_empty(), "{out}");
}

fn extra_driver(home: &std::path::Path, extra: &str) -> std::path::PathBuf {
    let file = home.join("proj/extra/explore.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        format!("---\nname: explore\ndescription: d\n{extra}---\nbody\n"),
    )
    .unwrap();
    let config = home.join(".config/busfactory/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, "[drivers]\nextra_dirs = [\"extra\"]\n").unwrap();
    file
}

#[test]
fn a_run_plan_names_the_lead_where_it_is_defined_and_what_trust_leaves_of_it_818g() {
    let home = xdg_temp();
    extra_driver(home.path(), "done_when: touch /nowhere\n");
    let (code, out, err) = run(
        home.path(),
        &["--json", "--plan", "--driver", "explore", "run", "--", "-"],
    );
    assert_eq!(code, 0, "{err}");
    let shown: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(shown["lead"]["scope"], "extra_dirs", "{shown}");
    assert!(
        shown["lead"]["done_when"].is_null(),
        "an untrusted done_when is shown as running: {shown}"
    );
    let config = home.path().join(".config/busfactory/config.toml");
    std::fs::write(
        &config,
        "[drivers]\nextra_dirs = [\"extra\"]\ntrusted_dirs = [\"extra\"]\n",
    )
    .unwrap();
    let (_, out, _) = run(
        home.path(),
        &["--json", "--plan", "--driver", "explore", "run", "--", "-"],
    );
    let trusted: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(trusted["lead"]["done_when"], "touch /nowhere", "{trusted}");
    assert_ne!(trusted["fingerprint"], shown["fingerprint"]);
}

#[test]
fn a_run_expecting_another_fingerprint_starts_nothing_and_says_what_changed_818g() {
    let home = xdg_temp();
    extra_driver(home.path(), "done_when: touch /nowhere\n");
    let (_, out, _) = run(
        home.path(),
        &["--json", "--plan", "--driver", "explore", "run", "--", "-"],
    );
    let shown: Value = serde_json::from_str(&out).unwrap();
    let fingerprint = shown["fingerprint"].as_str().unwrap();
    let config = home.path().join(".config/busfactory/config.toml");
    std::fs::write(
        &config,
        "[drivers]\nextra_dirs = [\"extra\"]\ntrusted_dirs = [\"extra\"]\n",
    )
    .unwrap();
    let (code, out, err) = run(
        home.path(),
        &[
            "--json",
            "--expect",
            fingerprint,
            "--driver",
            "explore",
            "run",
            "--",
            "-",
        ],
    );
    assert_ne!(code, 0, "{out}");
    assert!(
        err.contains("changed since you approved") && err.contains("config"),
        "{err}"
    );
    assert!(out.trim().is_empty(), "{out}");
}

#[test]
fn a_route_plan_lists_every_stop_with_its_driver_and_the_route_file_is_part_of_the_fingerprint_818g(
) {
    let home = xdg_temp();
    let route = home.path().join("proj/.busfactory/routes/ship.toml");
    std::fs::create_dir_all(route.parent().unwrap()).unwrap();
    std::fs::write(
        &route,
        "description = \"d\"\n\n[[stop]]\ndriver = \"explore\"\nprompt = \"go\"\n",
    )
    .unwrap();
    let plan = |home: &std::path::Path| {
        let (code, out, err) = run(
            home,
            &["--json", "--plan", "run", "--route", "ship", "--", "-"],
        );
        assert_eq!(code, 0, "{err}");
        serde_json::from_str::<Value>(&out).unwrap()
    };
    let first = plan(home.path());
    assert_eq!(
        first["route"]["stops"][0]["driver"]["name"], "explore",
        "{first}"
    );
    assert_eq!(first["route"]["stops"][0]["driver"]["built_in"], true);
    std::fs::write(
        &route,
        "description = \"e\"\n\n[[stop]]\ndriver = \"explore\"\nprompt = \"go\"\n",
    )
    .unwrap();
    assert_ne!(plan(home.path())["fingerprint"], first["fingerprint"]);
}
