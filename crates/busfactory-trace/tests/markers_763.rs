use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use busfactory_core::Redactor;
use busfactory_trace::replay::provenance;
use busfactory_trace::{
    AttemptRef, Batch, EventKind, Known, Origin, PayloadPolicy, StoreLimits, TraceEvent,
    TraceStore, Visibility,
};
use serde_json::{json, Value};
use uuid::Uuid;

const OLDER: &str = "was written by an older release and can't be continued";
const MS: u64 = 1_800_000_000_000;

fn v7(n: u64) -> Uuid {
    let mut tail = [0u8; 10];
    tail[2..].copy_from_slice(&n.to_be_bytes());
    uuid::Builder::from_unix_timestamp_millis(MS, &tail).into_uuid()
}

fn event(n: u64) -> TraceEvent {
    let attempt = AttemptRef {
        journey_id: Uuid::from_u128(1),
        attempt_id: Uuid::from_u128(2),
        parent_attempt_id: None,
        provider_extension: "org.busfactory.test".into(),
    };
    TraceEvent::new(
        &attempt,
        v7(n),
        EventKind::AttemptStarted,
        Origin::CliStream,
        Visibility::Observed,
        SystemTime::UNIX_EPOCH + Duration::from_millis(MS),
        "test/1",
    )
}

fn open(dir: &Path) -> Result<TraceStore, busfactory_trace::StoreError> {
    TraceStore::open(
        dir,
        Redactor::new(),
        PayloadPolicy::MetadataOnly,
        StoreLimits::default(),
    )
    .map(|(s, _)| s)
}

fn run_at(dir: &Path, version: u64) {
    fs::create_dir_all(dir).unwrap();
    let mut v = serde_json::to_value(event(1)).unwrap();
    v["schema_version"] = version.into();
    fs::write(dir.join("events.jsonl"), format!("{v}\n")).unwrap();
}

#[test]
fn an_older_trace_is_refused_with_one_sentence_and_left_as_it_was_763() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("run");
    run_at(&dir, 2);
    let before = fs::read(dir.join("events.jsonl")).unwrap();
    let said = open(&dir).err().expect("refused").to_string();
    assert_eq!(
        said,
        format!("{} {OLDER}", dir.join("events.jsonl").display())
    );
    assert_eq!(fs::read(dir.join("events.jsonl")).unwrap(), before);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    let (events, report) = TraceStore::read(&dir).unwrap();
    assert!(events.is_empty());
    assert_eq!(report.unsupported_schema, 1);
}

#[test]
fn a_fresh_trace_is_written_as_version_3_and_a_newer_one_is_not_read_763() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("run");
    let mut s = open(&dir).unwrap();
    s.append(Batch {
        events: vec![event(1)],
        payload: None,
    })
    .unwrap();
    drop(s);
    let line: Value = serde_json::from_str(
        fs::read_to_string(dir.join("events.jsonl"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(line["schema_version"], 3);
    let (events, report) = TraceStore::read(&dir).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(report.unsupported_schema, 0);

    let newer = tmp.path().join("newer");
    run_at(&newer, 4);
    let (events, report) = TraceStore::read(&newer).unwrap();
    assert!(events.is_empty());
    assert_eq!(report.unsupported_schema, 1);
}

fn manifest_at(dir: &Path, version: u64) {
    let manifest = json!({
        "kind": "busfactory.journey-manifest",
        "manifest_version": version,
        "route": { "name": "review", "revision": { "value": "1.2.0" }, "plan_hash": "sha256:ab" },
        "busfactory": { "version": { "value": "0.4.1" } },
    });
    fs::write(dir.join("journey-manifest.json"), manifest.to_string()).unwrap();
}

fn gaps(dir: &Path) -> Vec<String> {
    provenance(dir)
        .into_iter()
        .filter_map(|(_, k)| match k {
            Known::Gap(why) => Some(why),
            Known::Value(_) => None,
        })
        .collect()
}

#[test]
fn an_older_journey_manifest_is_named_in_every_row_and_a_fresh_one_is_read_763() {
    let tmp = tempfile::tempdir().unwrap();
    manifest_at(tmp.path(), 1);
    let before = fs::read(tmp.path().join("journey-manifest.json")).unwrap();
    let sentence = format!("journey-manifest.json {OLDER}");
    let rows = provenance(tmp.path());
    assert_eq!(rows.len(), 10);
    assert!(
        rows.iter().all(|(_, k)| *k == Known::Gap(sentence.clone())),
        "{rows:?}"
    );
    assert_eq!(
        fs::read(tmp.path().join("journey-manifest.json")).unwrap(),
        before
    );

    manifest_at(tmp.path(), 2);
    assert!(!gaps(tmp.path()).iter().any(|g| g.contains(OLDER)));
    let rows = provenance(tmp.path());
    assert!(rows
        .iter()
        .any(|(n, k)| n == "route_version" && *k == Known::Value("1.2.0".into())));

    manifest_at(tmp.path(), 3);
    assert!(gaps(tmp.path()).iter().all(|g| g.contains("newer")));
}
