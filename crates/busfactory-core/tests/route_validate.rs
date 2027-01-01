//! E2: `route::validate`, the semantic checks `parse` does not make, and the fixtures.

use std::path::{Path, PathBuf};

use busfactory_core::route::{validate, Route, RouteError, EXAMPLES};
use busfactory_core::DriverName;
use serde_json::Value;

fn roster() -> Vec<DriverName> {
    [
        "lead",
        "explore",
        "plan",
        "general",
        "instructor",
        "navigator",
        "search",
        "grep",
        "audit",
    ]
    .map(|n| DriverName::new(n).unwrap())
    .to_vec()
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/routes")
}

#[test]
fn an_unknown_driver_is_an_error_with_its_stop() {
    let text = "[[stop]]\ndriver = \"explore\"\nprompt = \"a {{input}}\"\n\n[[stop]]\ndriver = \"ghost\"\nprompt = \"b {{prev.summary}}\"\n";
    let v = validate(text, "t", &roster());
    assert!(!v.ok);
    assert_eq!(v.errors.len(), 1, "{v:?}");
    assert_eq!(v.errors[0].stop, Some(2));
    assert_eq!(v.errors[0].field.as_deref(), Some("driver"));
    assert!(v.errors[0].message.contains("ghost"), "{v:?}");
}

#[test]
fn parse_errors_and_roster_errors_come_together() {
    // Stop 1 has a bad template, stop 2 an unknown driver: one pass shows both.
    let text = "[[stop]]\ndriver = \"explore\"\nprompt = \"{{nope}}\"\n\n[[stop]]\ndriver = \"ghost\"\nprompt = \"x {{prev.summary}}\"\n";
    let v = validate(text, "t", &roster());
    let stops: Vec<_> = v.errors.iter().map(|e| e.stop).collect();
    assert_eq!(stops, [Some(1), Some(2)], "{v:?}");
}

#[test]
fn a_file_that_is_not_toml_or_has_unknown_keys_is_an_error_without_a_stop() {
    for text in [
        "stop = [",
        "flavour = 1\n[[stop]]\ndriver = \"explore\"\nprompt = \"p\"\n",
    ] {
        let v = validate(text, "t", &roster());
        assert!(!v.ok, "{text}");
        assert_eq!(v.errors.len(), 1, "{v:?}");
        assert_eq!(v.errors[0].stop, None);
    }
}

#[test]
fn a_gate_is_a_warning_that_quotes_the_command() {
    let text = "[[stop]]\ndriver = \"explore\"\nprompt = \"a\"\ngate = \"grep -q ok\"\n";
    let v = validate(text, "t", &roster());
    assert!(v.ok, "{v:?}");
    assert_eq!(v.warnings.len(), 1, "{v:?}");
    assert_eq!(v.warnings[0].stop, Some(1));
    assert!(v.warnings[0].message.contains("grep -q ok"), "{v:?}");
}

#[test]
fn an_unread_summary_is_a_warning() {
    let text = "[[stop]]\ndriver = \"explore\"\nprompt = \"a\"\n\n[[stop]]\ndriver = \"general\"\nprompt = \"b {{input}}\"\n";
    let v = validate(text, "t", &roster());
    assert!(v.ok);
    assert_eq!(v.warnings.len(), 1, "{v:?}");
    assert_eq!(v.warnings[0].stop, Some(1));
    // Read by name from two stops on, it is not unread.
    let named = "[[stop]]\ndriver = \"explore\"\nprompt = \"a\"\n\n[[stop]]\ndriver = \"plan\"\nprompt = \"b\"\n\n[[stop]]\ndriver = \"general\"\nprompt = \"{{stops.explore.summary}} {{prev.summary}}\"\n";
    let v = validate(named, "t", &roster());
    let unread: Vec<_> = v.warnings.iter().filter_map(|w| w.stop).collect();
    assert!(unread.is_empty(), "{v:?}");
}

#[test]
fn a_same_named_stop_in_between_hides_the_earlier_summary() {
    let text = "[[stop]]\ndriver = \"explore\"\nprompt = \"a\"\n\n[[stop]]\ndriver = \"explore\"\nprompt = \"b\"\n\n[[stop]]\ndriver = \"general\"\nprompt = \"{{stops.explore.summary}}\"\n";
    let v = validate(text, "t", &roster());
    let unread: Vec<_> = v.warnings.iter().filter_map(|w| w.stop).collect();
    assert_eq!(unread, [1], "{v:?}");
}

/// Stops whose id is not their driver, as in #514.
fn i514_stops(third: &str) -> String {
    format!("[[stop]]\nid = \"read\"\ndriver = \"explore\"\nprompt = \"a\"\n\n[[stop]]\nid = \"review\"\ndriver = \"audit\"\nprompt = \"b {{{{stops.read.summary}}}}\"\n\n[[stop]]\ndriver = \"plan\"\nprompt = \"c\"\n\n[[stop]]\ndriver = \"general\"\nprompt = \"{third} {{{{prev.summary}}}}\"\n")
}

#[test]
fn i514_a_read_by_stop_id_counts() {
    // `read` is read by the next stop, `review` two stops on, both by id.
    let v = validate(&i514_stops("{{stops.review.summary}}"), "t", &roster());
    assert!(v.ok, "{v:?}");
    assert!(v.warnings.is_empty(), "{v:?}");
}

#[test]
fn i514_a_stop_nobody_reads_is_named_by_its_id() {
    let v = validate(&i514_stops("d"), "t", &roster());
    assert!(v.ok, "{v:?}");
    assert_eq!(v.warnings.len(), 1, "{v:?}");
    assert_eq!(v.warnings[0].stop, Some(2), "{v:?}");
    assert!(
        v.warnings[0].message.contains("{{stops.review.summary}}"),
        "{v:?}"
    );
}

#[test]
fn i514_several_unread_stops_are_told_to_read_by_key() {
    let text = "[[stop]]\nid = \"a\"\ndriver = \"explore\"\nprompt = \"a\"\n\n[[stop]]\nid = \"b\"\ndriver = \"plan\"\nprompt = \"b\"\n\n[[stop]]\ndriver = \"general\"\nprompt = \"c\"\n";
    let v = validate(text, "t", &roster());
    assert_eq!(v.warnings.len(), 1, "{v:?}");
    assert!(v.warnings[0].message.contains("stops 1, 2 reads"), "{v:?}");
    assert!(
        v.warnings[0].message.contains("{{stops.<key>.summary}}"),
        "{v:?}"
    );
}

#[test]
fn i514_a_stop_with_an_id_still_answers_to_its_driver() {
    let text = i514_stops("{{stops.audit.summary}}");
    let v = validate(&text, "t", &roster());
    assert!(v.ok, "{v:?}");
    assert!(v.warnings.is_empty(), "{v:?}");
}

#[test]
fn i514_with_connections_a_read_by_stop_id_counts() {
    let text = "[[stop]]\nid = \"read\"\ndriver = \"explore\"\nprompt = \"a\"\n\n[[stop]]\ndriver = \"plan\"\nprompt = \"b\"\n\n[[stop]]\ndriver = \"general\"\nprompt = \"{{stops.read.summary}} {{prev.summary}}\"\n\n[[connection]]\nfrom = \"read\"\nto = \"plan\"\n\n[[connection]]\nfrom = \"plan\"\nto = \"general\"\n";
    let v = validate(text, "t", &roster());
    assert!(v.ok, "{v:?}");
    assert!(v.warnings.is_empty(), "{v:?}");
}

#[test]
fn i514_with_connections_a_stop_listed_earlier_can_read_a_later_one() {
    // The journey is `search`, `read`, `plan`, `general`; the file lists `plan` before the stop it reads.
    for (id, name) in [("id = \"read\"\n", "read"), ("", "explore")] {
        let text = format!("[[stop]]\ndriver = \"search\"\nprompt = \"s\"\n\n[[stop]]\ndriver = \"plan\"\nprompt = \"b {{{{stops.{name}.summary}}}}\"\n\n[[stop]]\n{id}driver = \"explore\"\nprompt = \"a {{{{prev.summary}}}}\"\n\n[[stop]]\ndriver = \"general\"\nprompt = \"c {{{{stops.plan.summary}}}}\"\n\n[[connection]]\nfrom = \"search\"\nto = \"{name}\"\n\n[[connection]]\nfrom = \"{name}\"\nto = \"plan\"\n\n[[connection]]\nfrom = \"plan\"\nto = \"general\"\n");
        let v = validate(&text, "t", &roster());
        assert!(v.ok, "{name}: {v:?}");
        assert!(v.warnings.is_empty(), "{name}: {v:?}");
    }
}

#[test]
fn i514_with_connections_prev_reads_the_connection_source_not_the_stop_listed_before() {
    // Both branches come off `explore`, so `general` reads it and nobody reads `plan`.
    let text = "[[stop]]\ndriver = \"explore\"\nprompt = \"a\"\n\n[[stop]]\ndriver = \"plan\"\nprompt = \"b\"\n\n[[stop]]\ndriver = \"general\"\nprompt = \"c {{prev.summary}}\"\n\n[[connection]]\nfrom = \"explore\"\nto = \"plan\"\n\n[[connection]]\nfrom = \"explore\"\nto = \"general\"\n";
    let v = validate(text, "t", &roster());
    assert!(v.ok, "{v:?}");
    assert_eq!(v.warnings.len(), 1, "{v:?}");
    assert_eq!(v.warnings[0].stop, Some(2), "{v:?}");
}

#[test]
fn marker_shapes_in_a_prompt_are_a_warning() {
    for marker in [
        "[hint]",
        "[shift ls]",
        "[mcp x]",
        "[hook x]",
        "[web x]",
        "[instructor]",
    ] {
        let text = format!("[[stop]]\ndriver = \"explore\"\nprompt = \"see {marker}\"\n");
        let v = validate(&text, "t", &roster());
        assert!(v.ok);
        assert_eq!(v.warnings.len(), 1, "{marker}: {v:?}");
        assert_eq!(v.warnings[0].field.as_deref(), Some("prompt"));
    }
    let plain = validate(
        "[[stop]]\ndriver = \"explore\"\nprompt = \"see [1] and [x]\"\n",
        "t",
        &roster(),
    );
    assert!(plain.warnings.is_empty(), "{plain:?}");
}

#[test]
fn the_shipped_examples_pass_against_the_builtin_roster() {
    for (name, text) in EXAMPLES {
        let v = validate(text, name, &roster());
        assert!(v.ok, "{name}: {v:?}");
    }
}

fn files(dir: &str) -> Vec<(String, String)> {
    let mut out: Vec<_> = std::fs::read_dir(fixtures().join(dir))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .map(|p| {
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                std::fs::read_to_string(&p).unwrap(),
            )
        })
        .collect();
    out.sort();
    out
}

#[test]
fn every_fixture_matches_its_expected_json() {
    for dir in ["valid", "invalid", "warnings", "semantic"] {
        let expected: Value = serde_json::from_str(
            &std::fs::read_to_string(fixtures().join("expected").join(format!("{dir}.json")))
                .unwrap(),
        )
        .unwrap();
        let found = files(dir);
        assert!(!found.is_empty(), "{dir}");
        assert_eq!(
            expected.as_object().unwrap().len(),
            found.len(),
            "{dir}: a fixture and its expected entry go together"
        );
        for (file, text) in found {
            let stem = file.trim_end_matches(".toml");
            let got = serde_json::to_value(validate(&text, stem, &roster())).unwrap();
            assert_eq!(got, expected[&file], "{dir}/{file}");
        }
    }
}

#[test]
fn invalid_fixtures_fail_parse_and_validate_names_the_same_stop() {
    for (file, text) in files("invalid") {
        let err = Route::parse("t", &text).expect_err(&file);
        let v = validate(&text, "t", &roster());
        let want = match err {
            RouteError::Stop { stop, .. } => Some(stop),
            _ => None,
        };
        assert_eq!(v.errors[0].stop, want, "{file}");
    }
}

#[test]
fn save_writes_the_golden_file_byte_for_byte_on_a_fixed_clock() {
    use busfactory_core::route::save;
    use std::time::{Duration, SystemTime};
    let dir = tempfile::tempdir().unwrap();
    let dirs = vec![dir.path().join("project")];
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let path = save(&dirs, false, "review", EXAMPLES[2].1, false, &roster(), at).unwrap();
    let golden = std::fs::read_to_string(fixtures().join("saved/review.toml")).unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), golden);
    // What `save` wrote is a valid route with the same stops as the example.
    assert_eq!(
        Route::parse("review", &golden),
        Route::parse("review", EXAMPLES[2].1)
    );
}

#[cfg(unix)]
#[test]
fn a_save_that_cannot_make_its_folder_names_the_folder_once_915() {
    use busfactory_core::route::save;
    use std::time::SystemTime;
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("blocker");
    std::os::unix::fs::symlink(dir.path().join("nowhere/at/all"), &blocker).unwrap();
    let folder = blocker.join("project");
    let dirs = vec![folder.clone()];
    let e = save(
        &dirs,
        false,
        "review",
        EXAMPLES[2].1,
        false,
        &roster(),
        SystemTime::UNIX_EPOCH,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(e.matches(folder.to_str().unwrap()).count(), 1, "{e}");
}

/// #496: `lanes` stops of `driver` that nothing reads, then a last stop that reads no summary
/// either. `leaf` is the extra line each lane carries.
fn j496_lanes(lanes: usize, driver: &str, leaf: &str) -> String {
    let mut text = String::new();
    for i in 1..=lanes {
        text.push_str(&format!(
            "[[stop]]\ndriver = \"{driver}\"\nprompt = \"lane {i} {{{{input}}}}\"\n{leaf}\n"
        ));
    }
    text.push_str("[[stop]]\ndriver = \"audit\"\nprompt = \"look at the PRs\"\n");
    text
}

#[test]
fn j496_twenty_six_identical_leaf_lanes_give_one_warning_naming_all_of_them() {
    let v = validate(&j496_lanes(26, "general", ""), "t", &roster());
    assert!(v.ok, "{v:?}");
    assert_eq!(v.warnings.len(), 1, "{v:?}");
    let list = (1..=26)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    assert!(v.warnings[0].message.contains(&list), "{v:?}");
    assert!(v.warnings[0].message.contains("output = \"none\""), "{v:?}");
    assert_eq!(v.warnings[0].stop, Some(1), "{v:?}");
}

#[test]
fn j496_lanes_of_different_drivers_are_still_one_warning() {
    let text = "[[stop]]\ndriver = \"explore\"\nprompt = \"a\"\n\n[[stop]]\ndriver = \"plan\"\nprompt = \"b\"\n\n[[stop]]\ndriver = \"general\"\nprompt = \"c\"\n";
    let v = validate(text, "t", &roster());
    assert_eq!(v.warnings.len(), 1, "{v:?}");
    assert!(v.warnings[0].message.contains("1, 2"), "{v:?}");
}

#[test]
fn j496_a_stop_marked_as_a_leaf_gives_no_warning() {
    let v = validate(
        &j496_lanes(26, "general", "output = \"none\""),
        "t",
        &roster(),
    );
    assert!(v.ok, "{v:?}");
    assert!(v.warnings.is_empty(), "{v:?}");
    let wf = Route::parse("t", &j496_lanes(2, "general", "output = \"none\"")).unwrap();
    assert_eq!(serde_json::to_value(wf.stops[0].output).unwrap(), "none");
}

#[test]
fn j496_the_one_stop_not_marked_is_still_named_alone() {
    let mut text = j496_lanes(3, "general", "output = \"none\"");
    text.insert_str(0, "[[stop]]\ndriver = \"explore\"\nprompt = \"x\"\n\n");
    let v = validate(&text, "t", &roster());
    assert_eq!(v.warnings.len(), 1, "{v:?}");
    assert_eq!(v.warnings[0].stop, Some(1), "{v:?}");
    assert!(
        v.warnings[0]
            .message
            .starts_with("nothing after this stop reads its summary"),
        "{v:?}"
    );
}

#[test]
fn j496_a_native_stop_may_say_none_but_not_json() {
    let native = |out: &str| {
        format!("[[stop]]\nid = \"lead\"\ndriver = \"general\"\nruntime = \"cli.claude\"\nprompt = \"p {{{{input}}}}\"\n\n[[stop]]\ndriver = \"explore\"\nruntime = \"cli.claude\"\nparent = \"lead\"\nmode = \"native\"\noutput = \"{out}\"\nprompt = \"q\"\n")
    };
    assert!(Route::parse("t", &native("none")).is_ok());
    assert!(Route::parse("t", &native("json")).is_err());
}

// #497: a route the CLI runs but `route_create` would refuse gets a warning that names the limit.
const J497_STOP: &str = "[[stop]]\ndriver = \"general\"\nprompt = \"{{input}}\"\n\n";

#[test]
fn j497_validate_warns_over_32_stops_and_names_the_limit() {
    let v = validate(&J497_STOP.repeat(33), "t", &roster());
    assert!(v.ok, "{v:?}");
    let w: Vec<_> = v
        .warnings
        .iter()
        .filter(|w| w.message.contains("route_create"))
        .collect();
    assert_eq!(w.len(), 1, "{v:?}");
    assert_eq!(w[0].stop, None, "{v:?}");
    assert!(w[0].message.contains("33 stops"), "{v:?}");
    assert!(w[0].message.contains("32"), "{v:?}");
    assert!(w[0].message.contains("--max-route-stops"), "{v:?}");
}

#[test]
fn j497_validate_warns_over_64_kib_and_names_the_limit() {
    let mut text = J497_STOP.to_owned();
    while text.len() <= 64 * 1024 {
        text.push_str("# padding padding padding padding padding padding padding padding\n");
    }
    let v = validate(&text, "t", &roster());
    assert!(v.ok, "{v:?}");
    let w: Vec<_> = v
        .warnings
        .iter()
        .filter(|w| w.message.contains("route_create"))
        .collect();
    assert_eq!(w.len(), 1, "{v:?}");
    assert!(w[0].message.contains("65536"), "{v:?}");
}

#[test]
fn j497_validate_is_quiet_at_exactly_the_limits() {
    let v = validate(&J497_STOP.repeat(32), "t", &roster());
    assert!(
        v.ok && v
            .warnings
            .iter()
            .all(|w| !w.message.contains("route_create")),
        "{v:?}"
    );
}
