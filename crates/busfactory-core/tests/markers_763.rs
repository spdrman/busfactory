#![allow(clippy::err_expect)]
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use busfactory_core::config::Persist;
use busfactory_core::driver::discover::discover;
use busfactory_core::persist::index::Index;
use busfactory_core::persist::session::{load, write_snapshot, SessionWriter, SNAPSHOT};
use busfactory_core::route::bundle;
use busfactory_core::route::compile::compile;
use busfactory_core::route::driver_handoff::{
    deliver, item, preview, preview_sha256, record, Context, Decision, DriverTransfer, Party,
    TransferRecord,
};
use busfactory_core::route::durable::{attempts, peek, Input, Run};
use busfactory_core::route::manifest::{journey_manifest, JourneyFacts};
use busfactory_core::route::{self, Route, Runtime};
use busfactory_core::state::{SCHEMA, SCHEMA_VERSION};
use busfactory_core::{App, DriverDef, DriverName, Redactor};
use busfactory_graph::mini::MiniGraph;
use busfactory_graph::{Graph, Value as GraphValue};
use indexmap::IndexMap;
use serde_json::{json, Value};

const OLDER: &str = "was written by an older release and can't be continued";

fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.insert(
                    p.strip_prefix(dir).unwrap().to_string_lossy().into_owned(),
                    std::fs::read(&p).unwrap(),
                );
            }
        }
    }
    out
}

fn session_at(dir: &Path, id: &str, version: i64) {
    std::fs::create_dir_all(dir.join("runs")).unwrap();
    let meta = json!({
        "schema_version": version,
        "id": id,
        "started": "2026-11-08T00:00:00.000Z",
        "topic": null,
        "cwd": "/tmp",
        "lead": "lead",
        "outcome": null,
        "ended": null,
    });
    std::fs::write(dir.join("session.json"), meta.to_string()).unwrap();
    let mut snap = App::new(MiniGraph::new(), || 5_000).graph.snapshot();
    snap.inputs
        .insert(SCHEMA_VERSION.into(), GraphValue::I64(version));
    write_snapshot(dir, &snap).unwrap();
    std::fs::write(dir.join("commits.jsonl.zst"), b"commit bytes").unwrap();
    std::fs::write(dir.join("msgs.jsonl.zst"), b"msgs bytes").unwrap();
}

#[test]
fn an_older_session_is_refused_with_one_sentence_and_left_as_it_was_763() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("s");
    session_at(&dir, "old-1", 1);
    let before = tree(&dir);

    let said = load(&dir).err().expect("refused").to_string();
    assert_eq!(
        said,
        format!("{} {OLDER}", dir.join("session.json").display())
    );
    let opened = SessionWriter::open(&dir, Redactor::new(), &Persist::default(), 1024)
        .err()
        .expect("refused")
        .to_string();
    assert_eq!(opened, said);
    assert_eq!(tree(&dir), before);
}

#[test]
fn a_snapshot_of_an_older_schema_alone_is_refused_naming_it_763() {
    let tmp = tempfile::tempdir().unwrap();
    let mut snap = App::new(MiniGraph::new(), || 5_000).graph.snapshot();
    snap.inputs
        .insert(SCHEMA_VERSION.into(), GraphValue::I64(1));
    write_snapshot(tmp.path(), &snap).unwrap();
    let before = tree(tmp.path());
    let said = load(tmp.path()).err().expect("refused").to_string();
    assert_eq!(
        said,
        format!("{} {OLDER}", tmp.path().join(SNAPSHOT).display())
    );
    assert_eq!(tree(tmp.path()), before);
}

#[test]
fn a_fresh_session_loads_and_a_newer_one_still_says_it_is_newer_763() {
    let tmp = tempfile::tempdir().unwrap();
    let fresh = tmp.path().join("fresh");
    session_at(&fresh, "fresh-1", SCHEMA);
    std::fs::remove_file(fresh.join("commits.jsonl.zst")).unwrap();
    let (snap, tail) = load(&fresh).unwrap();
    assert_eq!(
        snap.inputs.get(SCHEMA_VERSION),
        Some(&GraphValue::I64(SCHEMA))
    );
    assert!(tail.is_empty());
    SessionWriter::open(&fresh, Redactor::new(), &Persist::default(), 1024).unwrap();

    let newer = tmp.path().join("newer");
    session_at(&newer, "newer-1", SCHEMA + 1);
    let before = tree(&newer);
    let said = load(&newer).err().expect("refused").to_string();
    assert!(said.contains("newer"), "{said}");
    assert!(!said.contains(OLDER), "{said}");
    assert_eq!(tree(&newer), before);
}

#[test]
fn the_session_index_skips_an_older_session_and_lists_the_rest_763() {
    let tmp = tempfile::tempdir().unwrap();
    let sessions = tmp.path().join("sessions");
    session_at(&sessions.join("old"), "old-1", 1);
    session_at(&sessions.join("fresh"), "fresh-1", SCHEMA);
    let mut index = Index::open(&tmp.path().join("index.sqlite")).unwrap();
    assert_eq!(index.rebuild(&sessions).unwrap(), 1);
    let ids: Vec<Value> = index
        .list()
        .unwrap()
        .iter()
        .map(|s| s["id"].clone())
        .collect();
    assert_eq!(ids, vec![json!("fresh-1")]);
}

fn drivers() -> IndexMap<DriverName, DriverDef> {
    let dir = tempfile::tempdir().unwrap();
    discover(None, dir.path(), None, &[], &[]).unwrap().drivers
}

const ONE_READ: &str = r#"
name = "one-read"
description = "one read"

[[stop]]
id = "a"
driver = "explore"
requires = ["repo_read"]
prompt = "Look: {{input}}"
"#;

fn plan() -> Value {
    let wf = Route::parse("t", ONE_READ).unwrap();
    compile(&wf, ONE_READ, &drivers(), &Redactor::new()).unwrap()
}

fn started_journey(root: &Path) -> uuid::Uuid {
    let mut run = Run::create(root, &plan()).unwrap();
    run.apply(Input::Advance).unwrap();
    run.journey_id()
}

fn journal_of(root: &Path, id: uuid::Uuid) -> std::path::PathBuf {
    let attempt = attempts(root, id).unwrap()[0];
    root.join(id.to_string()).join(format!("{attempt}.jsonl"))
}

fn rewrite_journal(path: &Path, edit: impl Fn(&mut Value)) {
    let text = std::fs::read_to_string(path).unwrap();
    let mut out = String::new();
    for line in text.lines() {
        let mut v: Value = serde_json::from_str(line).unwrap();
        edit(&mut v);
        out.push_str(&v.to_string());
        out.push('\n');
    }
    std::fs::write(path, out).unwrap();
}

#[test]
fn an_older_journal_is_refused_with_one_sentence_and_left_as_it_was_763() {
    let tmp = tempfile::tempdir().unwrap();
    let id = started_journey(tmp.path());
    let journal = journal_of(tmp.path(), id);
    rewrite_journal(&journal, |v| {
        v.as_object_mut().unwrap().remove("version");
    });
    let before = tree(tmp.path());
    let said = Run::open(tmp.path(), id)
        .err()
        .expect("refused")
        .to_string();
    assert_eq!(said, format!("{} {OLDER}", journal.display()));
    let peeked = peek(tmp.path(), id).err().expect("refused").to_string();
    assert_eq!(peeked, said);
    assert_eq!(tree(tmp.path()), before);
}

#[test]
fn a_fresh_journal_opens_and_a_newer_one_still_says_it_is_newer_763() {
    let tmp = tempfile::tempdir().unwrap();
    let id = started_journey(tmp.path());
    let journal = journal_of(tmp.path(), id);
    let first: Value = serde_json::from_str(
        std::fs::read_to_string(&journal)
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(first["version"], 2);
    Run::open(tmp.path(), id).unwrap();
    peek(tmp.path(), id).unwrap();

    rewrite_journal(&journal, |v| v["version"] = json!(99));
    let before = tree(tmp.path());
    let said = Run::open(tmp.path(), id)
        .err()
        .expect("refused")
        .to_string();
    assert!(said.contains("newer"), "{said}");
    assert_eq!(tree(tmp.path()), before);
}

#[test]
fn an_older_plan_is_refused_with_one_sentence_and_left_as_it_was_763() {
    let tmp = tempfile::tempdir().unwrap();
    let id = started_journey(tmp.path());
    let plan_path = tmp.path().join(id.to_string()).join("plan.json");
    let mut old: Value = serde_json::from_slice(&std::fs::read(&plan_path).unwrap()).unwrap();
    old["manifest_version"] = json!(1);
    old["compiler"] = json!("busfactory-route-compiler/1");
    std::fs::write(&plan_path, serde_json::to_vec(&old).unwrap()).unwrap();
    let before = tree(tmp.path());
    let said = Run::open(tmp.path(), id)
        .err()
        .expect("refused")
        .to_string();
    assert_eq!(said, format!("{} {OLDER}", plan_path.display()));
    let peeked = peek(tmp.path(), id).err().expect("refused").to_string();
    assert_eq!(peeked, said);
    assert_eq!(tree(tmp.path()), before);
}

#[test]
fn a_fresh_plan_says_version_2_and_a_newer_one_still_says_it_is_newer_763() {
    let plan = plan();
    assert_eq!(plan["kind"], "busfactory.route.plan");
    assert_eq!(plan["manifest_version"], 2);
    assert_eq!(plan["compiler"], "busfactory-route-compiler/2");

    let tmp = tempfile::tempdir().unwrap();
    let id = started_journey(tmp.path());
    let plan_path = tmp.path().join(id.to_string()).join("plan.json");
    let mut newer: Value = serde_json::from_slice(&std::fs::read(&plan_path).unwrap()).unwrap();
    newer["manifest_version"] = json!(3);
    newer["compiler"] = json!("busfactory-route-compiler/3");
    std::fs::write(&plan_path, serde_json::to_vec(&newer).unwrap()).unwrap();
    let said = peek(tmp.path(), id).err().expect("refused").to_string();
    assert!(
        said.contains("newer") && said.contains("plan.json"),
        "{said}"
    );
}

fn kit() -> Vec<u8> {
    bundle::pack(
        "kit",
        "one",
        &[("explore".to_owned(), route::EXAMPLES[3].1.to_owned())],
        &[],
        None,
        &Redactor::new(),
    )
    .unwrap()
}

fn tar_entry(out: &mut Vec<u8>, path: &str, data: &[u8]) {
    let mut h = [0u8; 512];
    h[..path.len()].copy_from_slice(path.as_bytes());
    h[100..108].copy_from_slice(b"0000644\0");
    h[108..116].copy_from_slice(b"0000000\0");
    h[116..124].copy_from_slice(b"0000000\0");
    h[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
    h[136..148].copy_from_slice(b"00000000000\0");
    h[156] = b'0';
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h[148..156].copy_from_slice(b"        ");
    let sum: u32 = h.iter().map(|b| u32::from(*b)).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    out.extend_from_slice(&h);
    out.extend_from_slice(data);
    out.resize(out.len().div_ceil(512) * 512, 0);
}

fn kit_of_the_previous_release() -> Vec<u8> {
    let routes = ["work", "flows"].concat();
    let driver = ["ag", "ent"].concat();
    let stop = ["st", "ep"].concat();
    let manifest = format!(
        "format = 1\nname = \"kit\"\ndescription = \"one\"\n{routes} = [\"explore\"]\n{driver}s = []\n"
    );
    let route = format!("[[{stop}]]\n{driver} = \"explore\"\nprompt = \"Look: {{{{input}}}}\"\n");
    let mut out = Vec::new();
    tar_entry(&mut out, "manifest.toml", manifest.as_bytes());
    tar_entry(
        &mut out,
        &format!("{routes}/explore.toml"),
        route.as_bytes(),
    );
    out.extend([0u8; 1024]);
    out
}

#[test]
fn a_bundle_the_previous_release_packed_is_called_older_not_misplaced_763() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("kit.busfactory");
    std::fs::write(&path, kit_of_the_previous_release()).unwrap();
    let before = tree(tmp.path());
    let said = bundle::read_file(&path, &Redactor::new())
        .err()
        .expect("refused")
        .to_string();
    assert_eq!(said, format!("{} {OLDER}", path.display()));
    assert_eq!(tree(tmp.path()), before);
}

fn kit_with_format(digit: u8) -> Vec<u8> {
    let mut bytes = kit();
    let at = bytes.windows(9).position(|w| w == b"format = ").unwrap() + 9;
    bytes[at] = digit;
    bytes
}

#[test]
fn an_older_bundle_is_refused_with_one_sentence_and_left_as_it_was_763() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("old.busfactory");
    std::fs::write(&path, kit_with_format(b'1')).unwrap();
    let before = tree(tmp.path());
    let said = bundle::read_file(&path, &Redactor::new())
        .err()
        .expect("refused")
        .to_string();
    assert_eq!(said, format!("{} {OLDER}", path.display()));
    assert_eq!(tree(tmp.path()), before);
}

#[test]
fn a_fresh_bundle_reads_and_a_newer_one_still_says_it_is_newer_763() {
    let tmp = tempfile::tempdir().unwrap();
    let fresh = tmp.path().join("fresh.busfactory");
    std::fs::write(&fresh, kit()).unwrap();
    assert!(bundle::read_file(&fresh, &Redactor::new()).is_ok());
    assert_eq!(bundle::FORMAT, 2);

    let newer = tmp.path().join("newer.busfactory");
    std::fs::write(&newer, kit_with_format(b'9')).unwrap();
    let said = bundle::read_file(&newer, &Redactor::new())
        .err()
        .expect("refused")
        .to_string();
    assert!(said.contains("newer"), "{said}");
}

#[test]
fn a_listing_marks_an_older_bundle_and_keeps_the_rest_763() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("old.busfactory"), kit_with_format(b'1')).unwrap();
    std::fs::write(tmp.path().join("fresh.busfactory"), kit()).unwrap();
    std::fs::write(tmp.path().join("loose.toml"), ONE_READ).unwrap();
    let found = route::list_in(tmp.path(), "project");
    let old = found.iter().find(|f| f.name == "old.busfactory").unwrap();
    assert!(old
        .parsed
        .as_ref()
        .err()
        .unwrap()
        .to_string()
        .contains(OLDER));
    assert!(found
        .iter()
        .any(|f| f.name == "explore" && f.parsed.is_ok()));
    assert!(found.iter().any(|f| f.name == "loose" && f.parsed.is_ok()));
}

fn party(stop: &str, runtime: Runtime, provider: &str, account: &str) -> Party {
    Party {
        stop: stop.into(),
        runtime,
        provider: provider.into(),
        account: account.into(),
    }
}

fn crossing() -> (DriverTransfer, Vec<(String, Vec<u8>)>) {
    let t = DriverTransfer {
        context: Context {
            journey_id: "journey-1".into(),
            plan_hash: "sha256:plan-1".into(),
            from: party("draft", Runtime::CodexCli, "openai", "chatgpt-1"),
            to: party("review", Runtime::ClaudeCli, "anthropic", "claude-1"),
        },
        items: vec![item("prev.summary", "stop_output", b"a short draft")],
    };
    (t, vec![("prev.summary".into(), b"a short draft".to_vec())])
}

fn granted(t: &DriverTransfer) -> TransferRecord {
    let shown = preview_sha256(&preview(t));
    record(
        t.clone(),
        Decision::Granted { by: "rom" },
        &shown,
        "01937a3e-5b2c-7d4e-8f10-0123456789ab",
        1_700_000_000,
    )
    .unwrap()
}

#[test]
fn a_consent_from_an_older_release_is_refused_and_a_fresh_one_delivers_763() {
    let (t, contents) = crossing();
    assert_eq!(preview(&t)["version"], 2);
    let fresh = granted(&t);
    assert_eq!(
        deliver(&fresh, &t.context, contents.clone(), &mut BTreeSet::new()).unwrap(),
        contents
    );

    let mut as_old = serde_json::to_value(&fresh).unwrap();
    as_old.as_object_mut().unwrap().remove("version");
    let old: TransferRecord = serde_json::from_value(as_old).unwrap();
    let said = deliver(&old, &t.context, contents.clone(), &mut BTreeSet::new())
        .err()
        .expect("refused")
        .to_string();
    assert!(said.contains(OLDER), "{said}");

    let mut as_newer = serde_json::to_value(&fresh).unwrap();
    as_newer["version"] = json!(99);
    let newer: TransferRecord = serde_json::from_value(as_newer).unwrap();
    let said = deliver(&newer, &t.context, contents, &mut BTreeSet::new())
        .err()
        .expect("refused")
        .to_string();
    assert!(said.contains("newer"), "{said}");
}

#[test]
fn a_journey_manifest_says_version_2_763() {
    let facts = JourneyFacts {
        input: Some("x".into()),
        busfactory_version: "0.4.1".into(),
        os: "linux".into(),
        arch: "x86_64".into(),
        base_commit: Err("no repository".into()),
        dirty: Err("no repository".into()),
        env_names: Vec::new(),
        budgets: json!({}),
        rerun_of: None,
    };
    let manifest = journey_manifest(&plan(), &facts);
    assert_eq!(manifest["kind"], "busfactory.journey-manifest");
    assert_eq!(manifest["manifest_version"], 2);
}
