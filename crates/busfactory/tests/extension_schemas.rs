//! The schema files under `docs/schemas/extension/` (#286) against what the code accepts and
//! produces: the template and reference manifests, a published registry index, the events the
//! engines make for the recorded streams, and the fixture expectations. The checker is
//! `common/schema.rs`, which fails on a keyword it does not enforce.

mod common;

use std::path::{Path, PathBuf};

use busfactory_extension::manifest::Capability;
use busfactory_extension::package;
use busfactory_extension::registry::Registry;
use busfactory_trace::EventKind;
use common::schema::{check_against, lint_2020_12, load_from};
use serde_json::{json, Value};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn schema(name: &str) -> Value {
    load_from("extension", name)
}

fn manifest_json(dir: &str) -> Value {
    let text = std::fs::read_to_string(repo().join(dir).join("busfactory-extension.toml")).unwrap();
    toml::from_str::<Value>(&text).unwrap()
}

const EXAMPLES: [&str; 2] = [
    "examples/extensions/template",
    "examples/extensions/reference-cli",
];

#[test]
fn every_schema_is_2020_12_and_lints_clean() {
    for n in [
        "manifest-v1",
        "manifest-v2",
        "registry-v1",
        "event-v1",
        "fixture-expected-v1",
    ] {
        let s = schema(n);
        assert_eq!(
            s["$schema"], "https://json-schema.org/draft/2020-12/schema",
            "{n}"
        );
        assert_eq!(lint_2020_12(&s), Vec::<String>::new(), "{n}");
    }
}

#[test]
fn the_template_and_the_reference_manifest_validate() {
    // The template is schema 1, the reference extension schema 2 (typed flags, #334).
    for (dir, file) in [(EXAMPLES[0], "manifest-v1"), (EXAMPLES[1], "manifest-v2")] {
        assert_eq!(
            check_against(&schema(file), &manifest_json(dir)),
            Vec::<String>::new(),
            "{dir}"
        );
    }
}

#[test]
fn the_schema_refuses_what_the_host_refuses() {
    let s = schema("manifest-v1");
    let base = manifest_json(EXAMPLES[0]);
    type Edit = fn(&mut Value);
    let cases: [(&str, Edit); 7] = [
        ("an extra key", |v| v["surprise"] = json!(1)),
        ("credential access", |v| {
            v["permissions"]["read_provider_credentials"] = json!(true)
        }),
        ("network from the parser", |v| {
            v["permissions"]["external_network_from_parser"] = json!(true)
        }),
        ("a prompt in argv", |v| {
            v["execution"]["prompt"] = json!("argv")
        }),
        ("a path as an executable", |v| {
            v["cli"]["executable_candidates"] = json!(["/bin/sh"])
        }),
        ("an http source", |v| {
            v["source_url"] = json!("http://example.org")
        }),
        ("a missing capability", |v| {
            v["capabilities"]
                .as_object_mut()
                .unwrap()
                .remove("hook_channel");
        }),
    ];
    for (what, edit) in cases {
        let mut v = base.clone();
        edit(&mut v);
        assert!(
            !check_against(&s, &v).is_empty(),
            "the schema accepted {what}"
        );
    }
}

#[test]
fn the_schema_names_the_same_capabilities_and_event_kinds_as_the_code() {
    let template = manifest_json(EXAMPLES[0]);
    let caps: Vec<String> = template["capabilities"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    let m = schema("manifest-v1");
    let listed: Vec<String> = m["properties"]["capabilities"]["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect();
    let mut listed = listed;
    listed.sort();
    assert_eq!(listed, caps, "the schema's list is the template's list");
    // And the code reads the same names: each one is a variant.
    for c in &caps {
        serde_json::from_value::<Capability>(json!(c)).unwrap();
    }
    let kinds = [
        EventKind::JourneyStarted,
        EventKind::StopScheduled,
        EventKind::ConnectionDecided,
        EventKind::ApprovalRequested,
        EventKind::ApprovalResolved,
        EventKind::AttemptStarted,
        EventKind::AttemptCompleted,
        EventKind::AttemptFailed,
        EventKind::DriverStarted,
        EventKind::DriverStopped,
        EventKind::DriverAssigned,
        EventKind::MessageChunk,
        EventKind::ToolStarted,
        EventKind::ToolCompleted,
        EventKind::ToolFailed,
        EventKind::CheckpointWritten,
        EventKind::ArtifactCreated,
        EventKind::UsageReported,
        EventKind::AuthRequired,
        EventKind::GapDetected,
        EventKind::TraceWarning,
    ];
    let wire: Vec<Value> = kinds
        .iter()
        .map(|k| serde_json::to_value(k).unwrap())
        .collect();
    let e = schema("event-v1");
    assert_eq!(e["properties"]["kind"]["enum"].as_array().unwrap(), &wire);
}

#[test]
fn a_published_registry_index_validates_and_a_bad_hash_does_not() {
    let t = tempfile::tempdir().unwrap();
    for dir in EXAMPLES {
        Registry::publish(t.path(), &repo().join(dir)).unwrap();
    }
    let text = std::fs::read_to_string(t.path().join("busfactory-registry.json")).unwrap();
    let mut v: Value = serde_json::from_str(&text).unwrap();
    let s = schema("registry-v1");
    assert_eq!(check_against(&s, &v), Vec::<String>::new());
    v["entries"][0]["hash"] = json!("md5:abc");
    assert!(!check_against(&s, &v).is_empty());
}

#[test]
fn the_events_both_engines_make_for_the_recorded_streams_match_the_event_contract() {
    let s = schema("event-v1");
    for dir in EXAMPLES {
        let pkg = package::read(&repo().join(dir)).unwrap();
        for f in &pkg.manifest.fixtures.files {
            let o = busfactory_extension::conformance::observe(&pkg, f, "exit:0").unwrap();
            for e in &o.events {
                let v = serde_json::to_value(e).unwrap();
                assert_eq!(
                    check_against(&s, &v),
                    Vec::<String>::new(),
                    "{dir} {f}: {v}"
                );
            }
        }
    }
}

#[test]
fn every_expected_file_validates() {
    let s = schema("fixture-expected-v1");
    for dir in EXAMPLES {
        let pkg = package::read(&repo().join(dir)).unwrap();
        for f in &pkg.manifest.fixtures.files {
            let p = repo().join(dir).join(f.replace(".jsonl", ".expected.json"));
            let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
            assert_eq!(
                check_against(&s, &v),
                Vec::<String>::new(),
                "{}",
                p.display()
            );
        }
    }
}

/// The template with its rules swapped for a WASM module (#333), as TOML text.
fn wasm_manifest_text() -> String {
    let m = std::fs::read_to_string(repo().join(EXAMPLES[0]).join("busfactory-extension.toml"))
        .unwrap();
    let (from, to) = (
        m.find("[normalizer]").unwrap(),
        m.find("# Every capability").unwrap(),
    );
    format!(
        "{}[normalizer]\nengine = \"wasm-module\"\nmodule = \"wasm/parser.wasm\"\n\n{}",
        &m[..from],
        &m[to..]
    )
}

#[test]
fn a_manifest_naming_a_wasm_module_validates_and_a_module_that_climbs_does_not() {
    let s = schema("manifest-v1");
    let v: Value = toml::from_str(&wasm_manifest_text()).unwrap();
    assert_eq!(check_against(&s, &v), Vec::<String>::new());
    for bad in [
        "wasm/../x.wasm",
        "/etc/x.wasm",
        "other/x.wasm",
        "wasm/x.bin",
    ] {
        let mut v = v.clone();
        v["normalizer"]["module"] = json!(bad);
        assert!(
            !check_against(&s, &v).is_empty(),
            "the schema accepted {bad}"
        );
    }
}

#[cfg(feature = "wasm")]
#[test]
fn the_events_a_wasm_guest_makes_match_the_event_contract() {
    use std::collections::BTreeMap;
    let template = repo().join(EXAMPLES[0]);
    let mut files = BTreeMap::new();
    for f in ["LICENSE", "README.md"]
        .into_iter()
        .map(str::to_owned)
        .chain(
            std::fs::read_dir(template.join("fixtures"))
                .unwrap()
                .map(|e| format!("fixtures/{}", e.unwrap().file_name().to_string_lossy())),
        )
    {
        files.insert(f.clone(), std::fs::read(template.join(&f)).unwrap());
    }
    files.insert(
        "busfactory-extension.toml".into(),
        wasm_manifest_text().into_bytes(),
    );
    files.insert(
        "wasm/parser.wasm".into(),
        std::fs::read(repo().join("crates/busfactory-extension/tests/wasm-guest/parser.wasm"))
            .unwrap(),
    );
    let pkg = package::Package::from_files(files).unwrap();
    let s = schema("event-v1");
    for f in &pkg.manifest.fixtures.files {
        let o = busfactory_extension::conformance::observe(&pkg, f, "exit:0").unwrap();
        for e in &o.events {
            let v = serde_json::to_value(e).unwrap();
            assert_eq!(check_against(&s, &v), Vec::<String>::new(), "{f}: {v}");
        }
    }
}

/// #334: schema 2 has its own file; each schema file accepts its own version and refuses the other.
#[test]
fn issue_334_manifest_v2_accepts_typed_flags_and_v1_refuses_them() {
    let v1 = schema("manifest-v1");
    let v2 = schema("manifest-v2");
    assert_eq!(lint_2020_12(&v2), Vec::<String>::new());
    let reference = manifest_json(EXAMPLES[1]);
    assert_eq!(check_against(&v2, &reference), Vec::<String>::new());
    assert!(
        !check_against(&v1, &reference).is_empty(),
        "v1 accepted a schema 2 manifest"
    );
    let template = manifest_json(EXAMPLES[0]);
    assert!(
        !check_against(&v2, &template).is_empty(),
        "v2 accepted a schema 1 manifest"
    );
    assert_eq!(check_against(&v1, &template), Vec::<String>::new());

    #[allow(clippy::type_complexity)]
    let cases: [(&str, fn(&mut Value)); 5] = [
        ("a value", |v| {
            v["execution"]["typed"][0]["value"] = json!("gpt-5")
        }),
        ("a free-text kind", |v| {
            v["execution"]["typed"][0]["kind"] = json!("string")
        }),
        ("a flag with a value in it", |v| {
            v["execution"]["typed"][0]["flag"] = json!("--model=x")
        }),
        ("protocol text of schema 1", |v| {
            v["schema_version"] = json!("1")
        }),
        ("eleven typed flags", |v| {
            let t = v["execution"]["typed"][0].clone();
            v["execution"]["typed"] = json!(vec![t; 9]);
        }),
    ];
    for (what, edit) in cases {
        let mut v = reference.clone();
        edit(&mut v);
        assert!(!check_against(&v2, &v).is_empty(), "v2 accepted {what}");
    }
}

/// #345 review: schema 2 carries the WASM engine fields schema 1 has (#344), so a schema 2 WASM
/// manifest does not fail the published schema.
#[test]
fn issue_334_manifest_v2_names_the_wasm_module_engine_and_its_module() {
    let n = &schema("manifest-v2")["properties"]["normalizer"]["properties"];
    let engines = n["engine"]["enum"].as_array().unwrap();
    assert!(engines.iter().any(|e| e == "wasm-module"));
    assert!(n["module"]["pattern"]
        .as_str()
        .unwrap()
        .starts_with("^wasm/"));
}

/// #357: the Codex extension is a schema 2 manifest whose rules carry `when` conditions, so the
/// schema 2 file has to say them, and the schema 1 file has to keep refusing them.
#[test]
fn issue_357_the_codex_manifest_validates_and_schema_1_has_no_rule_conditions() {
    let codex = manifest_json("examples/extensions/codex");
    assert!(codex["normalizer"]["rule"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r.get("when").is_some()));
    assert_eq!(
        check_against(&schema("manifest-v2"), &codex),
        Vec::<String>::new()
    );
    let mut four = codex.clone();
    let cond = json!({ "pointer": "/a", "equals": "1" });
    four["normalizer"]["rule"][0]["when"] = json!(vec![cond; 4]);
    assert!(!check_against(&schema("manifest-v2"), &four).is_empty());
    let mut v1 = manifest_json(EXAMPLES[0]);
    v1["normalizer"]["rule"][0]["when"] = json!([{ "pointer": "/a", "equals": "1" }]);
    assert!(!check_against(&schema("manifest-v1"), &v1).is_empty());
    for f in ["basic", "tool-run", "tool-failed", "turn-failed"] {
        let o = repo()
            .join("examples/extensions/codex/fixtures")
            .join(format!("{f}.expected.json"));
        let v: Value = serde_json::from_str(&std::fs::read_to_string(o).unwrap()).unwrap();
        assert_eq!(
            check_against(&schema("fixture-expected-v1"), &v),
            Vec::<String>::new(),
            "{f}"
        );
    }
}

/// #358: the Gemini manifest (empty auth argv, a probed capability) validates against schema 2.
#[test]
fn issue_358_the_gemini_manifest_and_its_expected_files_validate() {
    assert_eq!(
        check_against(
            &schema("manifest-v2"),
            &manifest_json("examples/extensions/gemini")
        ),
        Vec::<String>::new()
    );
    for f in ["basic", "tool-run", "tool-failed", "result-error"] {
        let p = repo().join(format!(
            "examples/extensions/gemini/fixtures/{f}.expected.json"
        ));
        let v: Value = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
        assert_eq!(
            check_against(&schema("fixture-expected-v1"), &v),
            Vec::<String>::new(),
            "{f}"
        );
    }
}
