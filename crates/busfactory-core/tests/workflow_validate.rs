//! E2: `workflow::validate`, the semantic checks `parse` does not make, and the fixtures.

use std::path::{Path, PathBuf};

use busfactory_core::workflow::{validate, Workflow, WorkflowError, EXAMPLES};
use busfactory_core::AgentName;
use serde_json::Value;

fn roster() -> Vec<AgentName> {
    [
        "lead", "explore", "plan", "general", "advisor", "router", "search", "grep", "audit",
    ]
    .map(|n| AgentName::new(n).unwrap())
    .to_vec()
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/workflows")
}

#[test]
fn an_unknown_agent_is_an_error_with_its_step() {
    let text = "[[step]]\nagent = \"explore\"\nprompt = \"a {{input}}\"\n\n[[step]]\nagent = \"ghost\"\nprompt = \"b {{prev.summary}}\"\n";
    let v = validate(text, "t", &roster());
    assert!(!v.ok);
    assert_eq!(v.errors.len(), 1, "{v:?}");
    assert_eq!(v.errors[0].step, Some(2));
    assert_eq!(v.errors[0].field.as_deref(), Some("agent"));
    assert!(v.errors[0].message.contains("ghost"), "{v:?}");
}

#[test]
fn parse_errors_and_roster_errors_come_together() {
    // Step 1 has a bad template, step 2 an unknown agent: one pass shows both.
    let text = "[[step]]\nagent = \"explore\"\nprompt = \"{{nope}}\"\n\n[[step]]\nagent = \"ghost\"\nprompt = \"x {{prev.summary}}\"\n";
    let v = validate(text, "t", &roster());
    let steps: Vec<_> = v.errors.iter().map(|e| e.step).collect();
    assert_eq!(steps, [Some(1), Some(2)], "{v:?}");
}

#[test]
fn a_file_that_is_not_toml_or_has_unknown_keys_is_an_error_without_a_step() {
    for text in [
        "step = [",
        "flavour = 1\n[[step]]\nagent = \"explore\"\nprompt = \"p\"\n",
    ] {
        let v = validate(text, "t", &roster());
        assert!(!v.ok, "{text}");
        assert_eq!(v.errors.len(), 1, "{v:?}");
        assert_eq!(v.errors[0].step, None);
    }
}

#[test]
fn a_gate_is_a_warning_that_quotes_the_command() {
    let text = "[[step]]\nagent = \"explore\"\nprompt = \"a\"\ngate = \"grep -q ok\"\n";
    let v = validate(text, "t", &roster());
    assert!(v.ok, "{v:?}");
    assert_eq!(v.warnings.len(), 1, "{v:?}");
    assert_eq!(v.warnings[0].step, Some(1));
    assert!(v.warnings[0].message.contains("grep -q ok"), "{v:?}");
}

#[test]
fn an_unread_summary_is_a_warning() {
    let text = "[[step]]\nagent = \"explore\"\nprompt = \"a\"\n\n[[step]]\nagent = \"general\"\nprompt = \"b {{input}}\"\n";
    let v = validate(text, "t", &roster());
    assert!(v.ok);
    assert_eq!(v.warnings.len(), 1, "{v:?}");
    assert_eq!(v.warnings[0].step, Some(1));
    // Read by name from two steps on, it is not unread.
    let named = "[[step]]\nagent = \"explore\"\nprompt = \"a\"\n\n[[step]]\nagent = \"plan\"\nprompt = \"b\"\n\n[[step]]\nagent = \"general\"\nprompt = \"{{steps.explore.summary}} {{prev.summary}}\"\n";
    let v = validate(named, "t", &roster());
    let unread: Vec<_> = v.warnings.iter().filter_map(|w| w.step).collect();
    assert!(unread.is_empty(), "{v:?}");
}

#[test]
fn a_same_named_step_in_between_hides_the_earlier_summary() {
    let text = "[[step]]\nagent = \"explore\"\nprompt = \"a\"\n\n[[step]]\nagent = \"explore\"\nprompt = \"b\"\n\n[[step]]\nagent = \"general\"\nprompt = \"{{steps.explore.summary}}\"\n";
    let v = validate(text, "t", &roster());
    let unread: Vec<_> = v.warnings.iter().filter_map(|w| w.step).collect();
    assert_eq!(unread, [1], "{v:?}");
}

/// Steps whose id is not their agent, as in #514.
fn i514_steps(third: &str) -> String {
    format!("[[step]]\nid = \"read\"\nagent = \"explore\"\nprompt = \"a\"\n\n[[step]]\nid = \"review\"\nagent = \"audit\"\nprompt = \"b {{{{steps.read.summary}}}}\"\n\n[[step]]\nagent = \"plan\"\nprompt = \"c\"\n\n[[step]]\nagent = \"general\"\nprompt = \"{third} {{{{prev.summary}}}}\"\n")
}

#[test]
fn i514_a_read_by_step_id_counts() {
    // `read` is read by the next step, `review` two steps on, both by id.
    let v = validate(&i514_steps("{{steps.review.summary}}"), "t", &roster());
    assert!(v.ok, "{v:?}");
    assert!(v.warnings.is_empty(), "{v:?}");
}

#[test]
fn i514_a_step_nobody_reads_is_named_by_its_id() {
    let v = validate(&i514_steps("d"), "t", &roster());
    assert!(v.ok, "{v:?}");
    assert_eq!(v.warnings.len(), 1, "{v:?}");
    assert_eq!(v.warnings[0].step, Some(2), "{v:?}");
    assert!(
        v.warnings[0].message.contains("{{steps.review.summary}}"),
        "{v:?}"
    );
}

#[test]
fn i514_several_unread_steps_are_told_to_read_by_key() {
    let text = "[[step]]\nid = \"a\"\nagent = \"explore\"\nprompt = \"a\"\n\n[[step]]\nid = \"b\"\nagent = \"plan\"\nprompt = \"b\"\n\n[[step]]\nagent = \"general\"\nprompt = \"c\"\n";
    let v = validate(text, "t", &roster());
    assert_eq!(v.warnings.len(), 1, "{v:?}");
    assert!(v.warnings[0].message.contains("steps 1, 2 reads"), "{v:?}");
    assert!(
        v.warnings[0].message.contains("{{steps.<key>.summary}}"),
        "{v:?}"
    );
}

#[test]
fn i514_a_step_with_an_id_still_answers_to_its_agent() {
    let text = i514_steps("{{steps.audit.summary}}");
    let v = validate(&text, "t", &roster());
    assert!(v.ok, "{v:?}");
    assert!(v.warnings.is_empty(), "{v:?}");
}

#[test]
fn i514_with_routes_a_read_by_step_id_counts() {
    let text = "[[step]]\nid = \"read\"\nagent = \"explore\"\nprompt = \"a\"\n\n[[step]]\nagent = \"plan\"\nprompt = \"b\"\n\n[[step]]\nagent = \"general\"\nprompt = \"{{steps.read.summary}} {{prev.summary}}\"\n\n[[route]]\nfrom = \"read\"\nto = \"plan\"\n\n[[route]]\nfrom = \"plan\"\nto = \"general\"\n";
    let v = validate(text, "t", &roster());
    assert!(v.ok, "{v:?}");
    assert!(v.warnings.is_empty(), "{v:?}");
}

#[test]
fn i514_with_routes_a_step_listed_earlier_can_read_a_later_one() {
    // The run is `search`, `read`, `plan`, `general`; the file lists `plan` before the step it reads.
    for (id, name) in [("id = \"read\"\n", "read"), ("", "explore")] {
        let text = format!("[[step]]\nagent = \"search\"\nprompt = \"s\"\n\n[[step]]\nagent = \"plan\"\nprompt = \"b {{{{steps.{name}.summary}}}}\"\n\n[[step]]\n{id}agent = \"explore\"\nprompt = \"a {{{{prev.summary}}}}\"\n\n[[step]]\nagent = \"general\"\nprompt = \"c {{{{steps.plan.summary}}}}\"\n\n[[route]]\nfrom = \"search\"\nto = \"{name}\"\n\n[[route]]\nfrom = \"{name}\"\nto = \"plan\"\n\n[[route]]\nfrom = \"plan\"\nto = \"general\"\n");
        let v = validate(&text, "t", &roster());
        assert!(v.ok, "{name}: {v:?}");
        assert!(v.warnings.is_empty(), "{name}: {v:?}");
    }
}

#[test]
fn i514_with_routes_prev_reads_the_route_source_not_the_step_listed_before() {
    // Both branches come off `explore`, so `general` reads it and nobody reads `plan`.
    let text = "[[step]]\nagent = \"explore\"\nprompt = \"a\"\n\n[[step]]\nagent = \"plan\"\nprompt = \"b\"\n\n[[step]]\nagent = \"general\"\nprompt = \"c {{prev.summary}}\"\n\n[[route]]\nfrom = \"explore\"\nto = \"plan\"\n\n[[route]]\nfrom = \"explore\"\nto = \"general\"\n";
    let v = validate(text, "t", &roster());
    assert!(v.ok, "{v:?}");
    assert_eq!(v.warnings.len(), 1, "{v:?}");
    assert_eq!(v.warnings[0].step, Some(2), "{v:?}");
}

#[test]
fn marker_shapes_in_a_prompt_are_a_warning() {
    for marker in [
        "[hint]",
        "[run ls]",
        "[mcp x]",
        "[hook x]",
        "[web x]",
        "[advisor]",
    ] {
        let text = format!("[[step]]\nagent = \"explore\"\nprompt = \"see {marker}\"\n");
        let v = validate(&text, "t", &roster());
        assert!(v.ok);
        assert_eq!(v.warnings.len(), 1, "{marker}: {v:?}");
        assert_eq!(v.warnings[0].field.as_deref(), Some("prompt"));
    }
    let plain = validate(
        "[[step]]\nagent = \"explore\"\nprompt = \"see [1] and [x]\"\n",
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
fn invalid_fixtures_fail_parse_and_validate_names_the_same_step() {
    for (file, text) in files("invalid") {
        let err = Workflow::parse("t", &text).expect_err(&file);
        let v = validate(&text, "t", &roster());
        let want = match err {
            WorkflowError::Step { step, .. } => Some(step),
            _ => None,
        };
        assert_eq!(v.errors[0].step, want, "{file}");
    }
}

#[test]
fn save_writes_the_golden_file_byte_for_byte_on_a_fixed_clock() {
    use busfactory_core::workflow::save;
    use std::time::{Duration, SystemTime};
    let dir = tempfile::tempdir().unwrap();
    let dirs = vec![dir.path().join("project")];
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let path = save(&dirs, false, "review", EXAMPLES[2].1, false, &roster(), at).unwrap();
    let golden = std::fs::read_to_string(fixtures().join("saved/review.toml")).unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), golden);
    // What `save` wrote is a valid workflow with the same steps as the example.
    assert_eq!(
        Workflow::parse("review", &golden),
        Workflow::parse("review", EXAMPLES[2].1)
    );
}

/// #496: `lanes` steps of `agent` that nothing reads, then a last step that reads no summary
/// either. `leaf` is the extra line each lane carries.
fn j496_lanes(lanes: usize, agent: &str, leaf: &str) -> String {
    let mut text = String::new();
    for i in 1..=lanes {
        text.push_str(&format!(
            "[[step]]\nagent = \"{agent}\"\nprompt = \"lane {i} {{{{input}}}}\"\n{leaf}\n"
        ));
    }
    text.push_str("[[step]]\nagent = \"audit\"\nprompt = \"look at the PRs\"\n");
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
    assert_eq!(v.warnings[0].step, Some(1), "{v:?}");
}

#[test]
fn j496_lanes_of_different_agents_are_still_one_warning() {
    let text = "[[step]]\nagent = \"explore\"\nprompt = \"a\"\n\n[[step]]\nagent = \"plan\"\nprompt = \"b\"\n\n[[step]]\nagent = \"general\"\nprompt = \"c\"\n";
    let v = validate(text, "t", &roster());
    assert_eq!(v.warnings.len(), 1, "{v:?}");
    assert!(v.warnings[0].message.contains("1, 2"), "{v:?}");
}

#[test]
fn j496_a_step_marked_as_a_leaf_gives_no_warning() {
    let v = validate(
        &j496_lanes(26, "general", "output = \"none\""),
        "t",
        &roster(),
    );
    assert!(v.ok, "{v:?}");
    assert!(v.warnings.is_empty(), "{v:?}");
    let wf = Workflow::parse("t", &j496_lanes(2, "general", "output = \"none\"")).unwrap();
    assert_eq!(serde_json::to_value(wf.steps[0].output).unwrap(), "none");
}

#[test]
fn j496_the_one_step_not_marked_is_still_named_alone() {
    let mut text = j496_lanes(3, "general", "output = \"none\"");
    text.insert_str(0, "[[step]]\nagent = \"explore\"\nprompt = \"x\"\n\n");
    let v = validate(&text, "t", &roster());
    assert_eq!(v.warnings.len(), 1, "{v:?}");
    assert_eq!(v.warnings[0].step, Some(1), "{v:?}");
    assert!(
        v.warnings[0]
            .message
            .starts_with("nothing after this step reads its summary"),
        "{v:?}"
    );
}

#[test]
fn j496_a_native_step_may_say_none_but_not_json() {
    let native = |out: &str| {
        format!("[[step]]\nid = \"lead\"\nagent = \"general\"\nruntime = \"cli.claude\"\nprompt = \"p {{{{input}}}}\"\n\n[[step]]\nagent = \"explore\"\nruntime = \"cli.claude\"\nparent = \"lead\"\nmode = \"native\"\noutput = \"{out}\"\nprompt = \"q\"\n")
    };
    assert!(Workflow::parse("t", &native("none")).is_ok());
    assert!(Workflow::parse("t", &native("json")).is_err());
}

// #497: a workflow the CLI runs but `workflow_create` would refuse gets a warning that names the limit.
const J497_STEP: &str = "[[step]]\nagent = \"general\"\nprompt = \"{{input}}\"\n\n";

#[test]
fn j497_validate_warns_over_32_steps_and_names_the_limit() {
    let v = validate(&J497_STEP.repeat(33), "t", &roster());
    assert!(v.ok, "{v:?}");
    let w: Vec<_> = v
        .warnings
        .iter()
        .filter(|w| w.message.contains("workflow_create"))
        .collect();
    assert_eq!(w.len(), 1, "{v:?}");
    assert_eq!(w[0].step, None, "{v:?}");
    assert!(w[0].message.contains("33 steps"), "{v:?}");
    assert!(w[0].message.contains("32"), "{v:?}");
    assert!(w[0].message.contains("--max-workflow-steps"), "{v:?}");
}

#[test]
fn j497_validate_warns_over_64_kib_and_names_the_limit() {
    let mut text = J497_STEP.to_owned();
    while text.len() <= 64 * 1024 {
        text.push_str("# padding padding padding padding padding padding padding padding\n");
    }
    let v = validate(&text, "t", &roster());
    assert!(v.ok, "{v:?}");
    let w: Vec<_> = v
        .warnings
        .iter()
        .filter(|w| w.message.contains("workflow_create"))
        .collect();
    assert_eq!(w.len(), 1, "{v:?}");
    assert!(w[0].message.contains("65536"), "{v:?}");
}

#[test]
fn j497_validate_is_quiet_at_exactly_the_limits() {
    let v = validate(&J497_STEP.repeat(32), "t", &roster());
    assert!(
        v.ok && v
            .warnings
            .iter()
            .all(|w| !w.message.contains("workflow_create")),
        "{v:?}"
    );
}
