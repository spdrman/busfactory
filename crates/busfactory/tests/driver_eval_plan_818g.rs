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
