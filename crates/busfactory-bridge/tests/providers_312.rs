//! #312: what the Providers workspace reads, from a real store and real run journals.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use busfactory_bridge::controls::{providers, routes, runs, worktrees, Dirs};
use busfactory_core::route::durable::{Input, Run};
use busfactory_core::route::sched::Outcome;
use busfactory_extension::policy::Policy;
use busfactory_extension::registry::Registry;
use busfactory_extension::store::Store;
use serde_json::{json, Value};

fn dirs(root: &Path) -> Dirs {
    Dirs {
        extensions: root.join("data/extensions"),
        policy: root.join("config/extension-policy.toml"),
        config: root.join("config"),
        project: root.join("project"),
        runs: root.join("state/route-runs"),
        worktrees: root.join("cache/worktrees"),
    }
}

const CODEX: &str = "org.devshell.busfactory.codex-cli";

/// Installs the shipped Codex extension, with a `[ui]` table added.
fn install(root: &Path, d: &Dirs) {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/extensions/codex");
    let package = root.join("package");
    copy(&example, &package);
    let manifest = package.join("busfactory-extension.toml");
    let mut text = fs::read_to_string(&manifest).unwrap();
    text.push_str(
        "\n[ui]\nsummary = \"Runs the Codex you installed.\"\n[[ui.link]]\nlabel = \"Docs\"\nurl = \"https://developers.openai.com/codex/cli\"\n",
    );
    fs::write(&manifest, text).unwrap();
    let registry = root.join("registry");
    Registry::publish(&registry, &package).unwrap();
    Store::open(&d.extensions)
        .install(
            &Registry::open(&registry).unwrap(),
            &Policy::default(),
            CODEX,
            None,
            &[],
        )
        .unwrap();
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_dir() {
            copy(&e.path(), &to.join(e.file_name()));
        } else {
            fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

#[test]
fn an_installed_extension_shows_its_capabilities_provenance_and_who_owns_sign_in_312() {
    let tmp = tempfile::tempdir().unwrap();
    let d = dirs(tmp.path());
    install(tmp.path(), &d);
    let view = providers(&d);
    assert_eq!(view.problem, None);
    let p = &view.providers[0];
    assert_eq!((p.id.as_str(), p.provider.as_str()), (CODEX, "OpenAI"));
    assert_eq!(p.version.as_deref(), Some("0.1.0"));
    assert!(p
        .content_hash
        .as_deref()
        .unwrap()
        .starts_with("sha256-tree-v1:"));
    assert_eq!(p.signed_by, None);
    assert_eq!(p.cli_versions, ">=0.167.0, <0.168.0");
    assert_eq!(p.auth_owner, "vendor_cli");
    assert_eq!(p.auth_access, "forbidden");
    assert_eq!(p.status_command, "codex login status");
    assert_eq!(p.capabilities.len(), 13);
    assert_eq!(p.summary.as_deref(), Some("Runs the Codex you installed."));
    assert_eq!(p.links[0].label, "Docs");
    assert!(!view.policy.jev_revision.is_empty());
    assert!(view.policy.runtimes.iter().any(|r| r.id == "cli.codex"));
}

#[test]
fn a_disabled_extension_is_blocked_with_the_reason_and_blocks_its_routes_312() {
    let tmp = tempfile::tempdir().unwrap();
    let d = dirs(tmp.path());
    let flows = d.project.join(".busfactory/routes");
    fs::create_dir_all(&flows).unwrap();
    fs::write(
        flows.join("vendor.toml"),
        "name = \"vendor\"\n[[stop]]\ndriver = \"general\"\nruntime = \"cli.codex\"\nprompt = \"{{input}}\"\n",
    )
    .unwrap();
    let missing = &routes(&d, None)[0];
    assert!(
        missing
            .start_blocked
            .as_deref()
            .unwrap()
            .contains("not installed"),
        "{missing:?}"
    );
    install(tmp.path(), &d);
    Store::open(&d.extensions)
        .set_disabled(CODEX, true)
        .unwrap();
    assert!(providers(&d).providers[0]
        .blocked
        .as_deref()
        .unwrap()
        .contains("disabled"));
    let w = &routes(&d, None)[0];
    assert_eq!(w.scope, "project");
    assert!(
        w.start_blocked.as_deref().unwrap().contains("disabled"),
        "{w:?}"
    );
    assert_eq!(
        routes(&d, Some("no command"))[0].start_blocked.as_deref(),
        Some("no command")
    );
}

/// A two stop plan whose second stop moves the first one's output to another provider.
fn plan() -> Value {
    let source = "name = \"hand\"\n[[stop]]\ndriver = \"general\"\nprompt = \"{{input}}\"\n\
                  [[stop]]\ndriver = \"general\"\nruntime = \"cli.codex\"\nprompt = \"{{prev.summary}}\"\n";
    let wf = busfactory_core::route::Route::parse("hand", source).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let drivers = busfactory_core::driver::discover::discover(None, dir.path(), None, &[], &[])
        .unwrap()
        .drivers;
    busfactory_core::route::compile::compile(
        &wf,
        source,
        &drivers,
        &busfactory_core::Redactor::new(),
    )
    .unwrap()
}

#[test]
fn a_run_shows_its_decisions_and_each_control_says_why_it_is_off_312() {
    let tmp = tempfile::tempdir().unwrap();
    let d = dirs(tmp.path());
    let mut run = Run::create(&d.runs, &plan()).unwrap();
    let keys: Vec<String> = run
        .route_scheduler()
        .stops()
        .map(|(k, _)| k.to_owned())
        .collect();
    for (key, provider) in keys.iter().zip(["anthropic", "openai"]) {
        run.apply(Input::SetAccount {
            stop: key.clone(),
            provider: provider.into(),
            account: "main".into(),
        })
        .unwrap();
    }
    run.apply(Input::Advance).unwrap();
    run.apply(Input::Report {
        stop: keys[0].clone(),
        outcome: Outcome::Completed {
            artifact_valid: true,
        },
    })
    .unwrap();
    run.apply(Input::Advance).unwrap();
    fs::write(
        d.runs
            .join(run.journey_id().to_string())
            .join(format!("out-{}.txt", keys[0])),
        "secret words",
    )
    .unwrap();
    let id = run.journey_id();

    // While a process holds it: nothing to carry on, and only our own can be cancelled.
    let seen = &runs(&d, &[], None, &BTreeSet::new())[0];
    assert!(seen.live && !seen.ours, "{seen:?}");
    assert!(seen
        .resume_blocked
        .as_deref()
        .unwrap()
        .contains("working on this journey"));
    assert!(seen
        .cancel_blocked
        .as_deref()
        .unwrap()
        .contains("not started by this app"));
    assert!(seen
        .decisions
        .iter()
        .any(|x| x.source == "jev_deterministic"));
    let held = &seen.stops[1];
    assert_eq!(held.status, "waiting_approval");
    let driver_handoff = held
        .holds
        .iter()
        .find(|h| h.id.starts_with("driver_handoff:"))
        .unwrap();
    assert!(
        driver_handoff.text.contains("12 bytes") && driver_handoff.text.contains("openai (main)"),
        "{driver_handoff:?}"
    );
    assert!(!serde_json::to_string(seen)
        .unwrap()
        .contains("secret words"));
    let mine = &runs(&d, &[], None, &BTreeSet::from([id]))[0];
    assert_eq!(mine.cancel_blocked, None);

    // Reading changed nothing, and with the process gone the run is still the same.
    let journal = d
        .runs
        .join(id.to_string())
        .join(format!("{}.jsonl", run.attempt_id()));
    let before = fs::read(&journal).unwrap();
    drop(run);
    let after = &runs(&d, &[], None, &BTreeSet::new())[0];
    assert!(!after.live);
    assert_eq!(
        after.cancel_blocked.as_deref(),
        Some("no process is running it")
    );
    assert!(after
        .resume_blocked
        .as_deref()
        .unwrap()
        .contains("not in this project"));
    assert_eq!(fs::read(&journal).unwrap(), before);
    let wire = serde_json::to_string(after).unwrap();
    assert!(!wire.contains(tmp.path().to_str().unwrap()), "{wire}");
}

#[test]
fn a_damaged_journal_is_reported_and_a_kept_worktree_says_it_cannot_be_reviewed_here_312() {
    let tmp = tempfile::tempdir().unwrap();
    let d = dirs(tmp.path());
    let run = Run::create(&d.runs, &plan()).unwrap();
    let journal = d
        .runs
        .join(run.journey_id().to_string())
        .join(format!("{}.jsonl", run.attempt_id()));
    drop(run);
    let text = fs::read_to_string(&journal).unwrap();
    fs::write(&journal, text.replacen("\"seq\":1", "\"seq\":7", 1)).unwrap();
    let seen = &runs(&d, &[], None, &BTreeSet::new())[0];
    assert_eq!(seen.state, "unreadable");
    let why = seen.problem.as_deref().unwrap();
    assert!(!why.contains(tmp.path().to_str().unwrap()), "{why}");
    assert!(seen.resume_blocked.is_some() && seen.cancel_blocked.is_some());

    fs::create_dir_all(d.worktrees.join("session-1/run-1")).unwrap();
    let kept = worktrees(&d);
    assert_eq!(
        (kept[0].session.as_str(), kept[0].run.as_str()),
        ("session-1", "run-1")
    );
    assert!(kept[0].review.contains("not possible from the app"));
    assert_eq!(
        json!(worktrees(&dirs(&tmp.path().join("empty")))),
        json!([])
    );
}
