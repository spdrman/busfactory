//! #314: recorded replay. The state at a cursor is the projection of the events up to it, playing
//! runs nothing and writes nothing, and a missing number stays missing.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use busfactory_trace::replay::{provenance, Replay};
use busfactory_trace::{
    project, AttemptRef, EventIds, EventKind, Known, Origin, TraceEvent, Visibility,
};
use serde_json::json;
use uuid::Uuid;

/// A lead that delegates to a child every 50 events; the rest are tool calls. One event every
/// 10 ms, so a run of `n` events lasts about `n / 100` seconds.
fn run(n: usize) -> Vec<TraceEvent> {
    let attempt = AttemptRef {
        journey_id: Uuid::from_u128(1),
        attempt_id: Uuid::from_u128(2),
        parent_attempt_id: None,
        provider_extension: "org.busfactory.test".into(),
    };
    let mut ids = EventIds::default();
    let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
    (0..n)
        .map(|i| {
            let at = t0 + Duration::from_millis(10 * i as u64);
            let child = format!("child-{}", i / 50);
            let (kind, driver) = match i % 50 {
                0 => (EventKind::DriverStarted, child),
                i if i % 2 == 1 => (EventKind::ToolStarted, child),
                _ => (EventKind::ToolCompleted, child),
            };
            let mut e = TraceEvent::new(
                &attempt,
                ids.next(at, &[&i.to_le_bytes()]),
                kind,
                Origin::CliStream,
                Visibility::Observed,
                at,
                "test/1",
            );
            e.position = i as u64 + 1;
            e.driver_id = Some(driver);
            e.parent_driver_id = Some("lead".into());
            if kind != EventKind::DriverStarted {
                e.native.tool_use_id = Some(format!("tool-{}", (i - 1) / 2));
                // A command that would leave a mark if replaying ever ran it.
                e.data = json!({ "tool": "Bash", "command": "touch ran-314" });
            }
            e
        })
        .collect()
}

#[test]
fn the_state_at_a_cursor_is_the_projection_of_the_events_up_to_it_314() {
    // Long enough that the snapshots have been thinned twice.
    let events = run(20_000);
    let mut replay = Replay::default();
    // Grown in pieces, as a followed run is.
    for end in [1, 499, 500, 9_000, 20_000] {
        replay.extend(&events[..end]);
    }
    for cursor in [
        0, 1, 7, 499, 500, 501, 1999, 2000, 8001, 15_999, 19_999, 20_000,
    ] {
        assert_eq!(
            replay.at(&events, cursor).finish(),
            project(&events[..cursor]),
            "cursor {cursor}"
        );
    }
    // Past the end is the end, and going back works after going forward.
    assert_eq!(replay.at(&events, 99_999).finish(), project(&events));
    assert_eq!(replay.at(&events, 3).finish(), project(&events[..3]));
    assert!(replay.snapshots() <= 16, "{}", replay.snapshots());
}

#[test]
fn playing_moves_forward_at_the_recorded_pace_over_the_speed_314() {
    let events = run(1000);
    let replay = Replay::default();
    // 10 ms apart: at 1x a frame is the 100 ms floor and takes in what happened in it.
    assert_eq!(replay.next_frame(&events, 100, 1), Some((110, 100)));
    // Four times faster covers four times as much in the same frame.
    assert_eq!(replay.next_frame(&events, 100, 4), Some((140, 100)));
    // Speed 0 is read as 1, the start is a frame like any other and the end has none.
    assert_eq!(replay.next_frame(&events, 100, 0), Some((110, 100)));
    assert_eq!(replay.next_frame(&events, 0, 1).map(|f| f.1), Some(100));
    assert_eq!(replay.next_frame(&events, 1000, 1), None);
    // A long quiet stretch waits at most two seconds.
    let mut quiet = run(3);
    quiet[2].observed_at = "2030-01-01T00:00:00.000Z".into();
    assert_eq!(replay.next_frame(&quiet, 2, 1), Some((3, 2000)));
}

/// Every file under `dir` with its bytes.
fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                fs::read(e.path()).unwrap(),
            )
        })
        .collect()
}

#[test]
fn replaying_has_no_side_effect_and_nothing_to_have_one_with_314() {
    let dir = tempfile::tempdir().unwrap();
    let events = run(300);
    let lines: String = events
        .iter()
        .map(|e| serde_json::to_string(e).unwrap() + "\n")
        .collect();
    fs::write(dir.path().join("events.jsonl"), lines).unwrap();
    let before = files(dir.path());
    let mut replay = Replay::default();
    replay.extend(&events);
    for cursor in 0..=events.len() {
        replay.at(&events, cursor).finish();
        replay.next_frame(&events, cursor, 64);
    }
    provenance(dir.path());
    assert_eq!(files(dir.path()), before);
    assert!(!Path::new("ran-314").exists() && !dir.path().join("ran-314").exists());

    // The replay code has no way to call a model or a tool: it starts no process, opens no
    // socket, and its crate depends on no provider.
    let src = include_str!("../src/replay.rs");
    for word in [
        "std::process",
        "std::net",
        "Command::new",
        "busfactory_provider",
    ] {
        assert!(!src.contains(word), "{word}");
    }
    let manifest = include_str!("../Cargo.toml");
    for dep in [
        "busfactory-provider",
        "busfactory-supervisor",
        "reqwest",
        "tokio",
    ] {
        assert!(!manifest.contains(dep), "{dep}");
    }
}

#[test]
fn provenance_comes_from_the_journey_manifest_and_a_hole_is_named_314() {
    let dir = tempfile::tempdir().unwrap();
    let value = |rows: &[(String, Known<String>)], name: &str| {
        rows.iter().find(|r| r.0 == name).unwrap().1.clone()
    };
    let none = provenance(dir.path());
    assert!(
        none.iter()
            .all(|r| matches!(&r.1, Known::Gap(w) if w.contains("journey-manifest.json"))),
        "{none:?}"
    );

    let manifest = json!({
        "kind": "busfactory.journey-manifest",
        "manifest_version": 2,
        "route": { "name": "review", "revision": { "value": "1.2.0" }, "plan_hash": "sha256:ab" },
        "busfactory": { "version": { "value": "0.2.1" } },
        "host": { "os": { "value": "linux" }, "arch": { "value": "x86_64" } },
        "runtimes": [{
            "id": "claude",
            "version": { "unknown": "probed when a run launches it" },
            "extension_version": { "value": "0.3.0" }
        }],
        "repository": { "base_commit": { "value": "6d8679f" } },
        "environment": { "variable_names": ["HOME", "PATH"], "fingerprint": "sha256:cd" },
        "execution": { "rerun_of": { "value": "run-before" } }
    });
    fs::write(
        dir.path().join("journey-manifest.json"),
        manifest.to_string(),
    )
    .unwrap();
    let rows = provenance(dir.path());
    let text = |name: &str| match value(&rows, name) {
        Known::Value(v) => v,
        Known::Gap(why) => format!("gap: {why}"),
    };
    assert_eq!(text("route_version"), "1.2.0");
    assert_eq!(text("busfactory_version"), "0.2.1");
    assert_eq!(text("host"), "linux x86_64");
    assert_eq!(text("extension_versions"), "claude 0.3.0");
    assert_eq!(
        text("runtime_versions"),
        "gap: claude: probed when a run launches it"
    );
    assert!(text("environment").starts_with("2 variables"));
    // A rerun says so: a new execution, not the recording played again.
    assert_eq!(
        text("execution"),
        "rerun of run-before: a new run, and its outcome may differ"
    );

    fs::write(dir.path().join("journey-manifest.json"), "{not json").unwrap();
    assert!(matches!(
        value(&provenance(dir.path()), "route"),
        Known::Gap(w) if w.contains("not JSON")
    ));
}
