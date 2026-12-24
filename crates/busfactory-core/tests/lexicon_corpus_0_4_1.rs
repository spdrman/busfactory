use std::path::{Path, PathBuf};

use busfactory_core::agent::def::parse;
use busfactory_core::agent::discover::discover;
use busfactory_core::config::load;
use busfactory_core::replay::{msg_from_json, msg_to_json, replay_hash};
use busfactory_core::state::migrate::{chain, version_of};
use busfactory_core::state::{SCHEMA, SCHEMA_VERSION};
use busfactory_core::workflow::compile::{compile, plan_hash};
use busfactory_core::workflow::durable::{attempts, trace, Input, Run};
use busfactory_core::workflow::jev;
use busfactory_core::workflow::sched::{RunState, Scheduler};
use busfactory_core::workflow::Workflow;
use busfactory_core::{App, DefSource, Redactor, Scope};
use busfactory_graph::mini::MiniGraph;
use busfactory_graph::{Graph, Snapshot, Value};
use serde_json::Value as Json;
use uuid::Uuid;

fn corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/lexicon-0.4.1")
}

fn read(rel: &str) -> String {
    let path = corpus().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn revisions() -> Json {
    serde_json::from_str(&read("revisions.json")).unwrap()
}

fn plan_of(text: &str) -> Json {
    let dir = tempfile::tempdir().unwrap();
    let agents = discover(None, dir.path(), None, &[], &[]).unwrap().agents;
    let wf = Workflow::parse("t", text).unwrap();
    compile(&wf, text, &agents, &Redactor::new()).unwrap()
}

#[test]
fn a_busfactory_config_of_0_4_1_with_devq_keys_and_mcp_allow_still_loads() {
    let loaded = load(&corpus().join("busfactory-config.toml"), None).unwrap();
    assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    let config = loaded.config;
    assert_eq!(
        config.control.mcp_allow,
        ["devq-control", "devq-setup", "session-list"]
    );
    assert_eq!(config.tools.devq_timeout_secs, 900);
    assert_eq!(config.tools.devq_local, ["docker *", "open *"]);
    let routes: Vec<(&str, &str, Option<&str>)> = config
        .tools
        .devq_route
        .iter()
        .map(|r| {
            (
                r.pattern.as_str(),
                r.profile.as_str(),
                r.platform.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        routes,
        [
            ("cargo test*", "unit-test", None),
            ("cargo build*", "build", Some("amd64"))
        ]
    );
    assert_eq!(config.router.threshold, 0.8);
    assert_eq!(config.advisor.checkpoints, ["before_plan", "before_done"]);
    assert_eq!(config.schedules.len(), 1);
    assert_eq!(config.schedules[0].name, "nightly-review");
}

#[test]
fn a_workflow_toml_and_its_plan_of_0_4_1_compile_to_the_same_bytes() {
    let plan = plan_of(&read("workflow.toml"));
    let on_disk = read("plan.json");
    assert_eq!(serde_json::to_string_pretty(&plan).unwrap() + "\n", on_disk);
    let value: Json = serde_json::from_str(&on_disk).unwrap();
    assert_eq!(value["plan_hash"].as_str().unwrap(), plan_hash(&value));
    assert!(value["edges"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "route"));
    Scheduler::new(&value).unwrap();
}

#[test]
fn the_jev_rules_and_the_scheduler_text_still_hash_to_the_revisions_0_4_1_stored() {
    let revisions = revisions();
    assert_eq!(jev::policy_revision(), revisions["policy_revision"]);
    let dir = tempfile::tempdir().unwrap();
    let plan: Json = serde_json::from_str(&read("plan.json")).unwrap();
    let run = Run::create(dir.path(), &plan).unwrap();
    assert_eq!(
        run.scheduler().scheduler_revision(),
        revisions["scheduler_revision"]
    );
}

fn copy_run(kind: &str) -> (tempfile::TempDir, Uuid) {
    let from = corpus().join("workflow-runs").join(kind);
    let root = tempfile::tempdir().unwrap();
    let run_dir = std::fs::read_dir(&from)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let run_id: Uuid = run_dir
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let to = root.path().join(run_id.to_string());
    std::fs::create_dir(&to).unwrap();
    for entry in std::fs::read_dir(&run_dir).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&to, std::fs::Permissions::from_mode(0o700)).unwrap();
        for entry in std::fs::read_dir(&to).unwrap() {
            std::fs::set_permissions(
                entry.unwrap().path(),
                std::fs::Permissions::from_mode(0o600),
            )
            .unwrap();
        }
    }
    (root, run_id)
}

#[test]
fn a_finished_workflow_journal_of_0_4_1_replays_with_its_hash_chain_and_pinned_plan() {
    let (root, run_id) = copy_run("finished");
    let attempt = attempts(root.path(), run_id).unwrap();
    assert_eq!(attempt.len(), 1);
    let before = trace(root.path(), run_id, attempt[0]).unwrap();
    assert!(before.len() >= 6);
    let run = Run::open(root.path(), run_id).unwrap();
    assert_eq!(run.scheduler().plan_hash(), revisions()["deploy_plan_hash"]);
    assert_eq!(
        run.scheduler().scheduler_revision(),
        revisions()["scheduler_revision"]
    );
    assert_eq!(run.scheduler().state(), RunState::Completed);
    assert_eq!(trace(root.path(), run_id, attempt[0]).unwrap(), before);
}

#[test]
fn a_workflow_journal_cut_mid_step_in_0_4_1_opens_and_asks_for_reconciliation() {
    let (root, run_id) = copy_run("cut");
    let mut run = Run::open(root.path(), run_id).unwrap();
    run.apply(Input::Resume).unwrap();
    assert_eq!(run.scheduler().state(), RunState::RequiresReconciliation);
}

#[test]
fn an_edited_workflow_journal_of_0_4_1_is_still_refused() {
    let (root, run_id) = copy_run("finished");
    let attempt = attempts(root.path(), run_id).unwrap()[0];
    let path = root
        .path()
        .join(run_id.to_string())
        .join(format!("{attempt}.jsonl"));
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replacen("rom", "eve", 1)).unwrap();
    assert!(Run::open(root.path(), run_id).is_err());
}

#[test]
fn a_session_snapshot_of_0_4_1_migrates_and_hydrates() {
    let snap: Snapshot = serde_json::from_str(&read("session/snapshot.json")).unwrap();
    let version = version_of(&snap);
    assert_eq!(version, 1);
    let snap = chain(version, snap).unwrap();
    let mut app = App::new(MiniGraph::new(), || 0);
    app.hydrate(snap, &[]).unwrap();
    assert_eq!(
        app.graph.read_key(SCHEMA_VERSION),
        Some(&Value::I64(SCHEMA))
    );
    assert!(app.graph.read_key("model:session:id").is_some());
}

#[test]
fn recorded_sessions_of_0_4_1_replay_to_their_hashes_and_survive_a_decode_and_encode() {
    for name in [
        "explore-fake",
        "advisor-and-router",
        "delegate-mention",
        "ledger-and-handoff",
    ] {
        let msgs = read(&format!("replay/{name}/msgs.jsonl"));
        assert_eq!(
            replay_hash(&msgs).unwrap(),
            read(&format!("replay/{name}/snapshot.hash")).trim(),
            "{name}"
        );
        for line in msgs.lines() {
            let v: Json = serde_json::from_str(line).unwrap();
            let msg = msg_from_json(&v).unwrap();
            assert_eq!(msg_to_json(&msg).unwrap(), v, "{name}");
        }
    }
}

#[test]
fn agent_definitions_of_0_4_1_keep_their_four_role_words() {
    for role in ["lead", "worker", "advisor", "router"] {
        let source = DefSource {
            path: None,
            scope: Scope::Project,
        };
        let (def, warnings) = parse(&read(&format!("agents/{role}.md")), source).unwrap();
        assert!(warnings.is_empty(), "{role}: {warnings:?}");
        assert_eq!(def.role.as_str(), role);
    }
}
