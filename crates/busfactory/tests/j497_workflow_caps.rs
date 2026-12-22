//! #497: `busfactory mcp --max-workflow-steps`, the warning of `busfactory workflow validate` and the
//! numbers in docs/MCP.md.

mod common;

use std::fs;

use busfactory_testkit::xdg_temp;
use common::mcp_client::{McpClient, Protocol};
use serde_json::json;

const STEP: &str = "[[step]]\nagent = \"general\"\nprompt = \"{{input}}\"\n\n";

#[test]
fn j497_help_describes_the_flag_and_its_default() {
    let home = xdg_temp();
    let out = common::busfactory(home.path(), &["mcp", "--help"]);
    let help = String::from_utf8_lossy(&out.stdout).into_owned();
    let line = help
        .lines()
        .find(|l| l.contains("--max-workflow-steps"))
        .unwrap_or_default();
    assert!(!line.is_empty(), "{help}");
    assert!(help.contains("default 32"), "{help}");
}

#[test]
fn j497_zero_steps_is_a_usage_error() {
    let home = xdg_temp();
    let out = common::busfactory(
        home.path(),
        &["mcp", "--allow", "write", "--max-workflow-steps", "0"],
    );
    assert_eq!(out.status.code(), Some(2), "{}", common::stderr(&out));
    // an unknown flag exits 2 too, so the message has to be the one about the number
    assert!(
        common::stderr(&out).contains("at least 1"),
        "{}",
        common::stderr(&out)
    );
}

#[test]
fn j497_the_flag_needs_allow_write() {
    let home = xdg_temp();
    let out = common::busfactory(home.path(), &["mcp", "--max-workflow-steps", "40"]);
    assert_eq!(out.status.code(), Some(2), "{}", common::stderr(&out));
    assert!(
        common::stderr(&out).contains("--allow write"),
        "{}",
        common::stderr(&out)
    );
}

#[test]
fn j497_the_flag_reaches_workflow_create_on_both_protocols() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        fs::create_dir_all(home.path().join("proj/.busfactory")).unwrap();
        let args = json!({ "name": "wide", "scope": "project", "toml": STEP.repeat(40) });
        let mut c = McpClient::start(
            home.path(),
            p,
            &["--allow", "write", "--max-workflow-steps", "40"],
        );
        let made = c.call("workflow_create", args.clone()).expect("create");
        assert_ne!(made["isError"], true, "{p:?}: {made}");
        assert!(home
            .path()
            .join("proj/.busfactory/workflows/wide.toml")
            .is_file());
        let mut d = McpClient::start(home.path(), p, &["--allow", "write"]);
        let refused = d
            .call(
                "workflow_create",
                json!({ "name": "wide2", "scope": "project", "toml": STEP.repeat(40) }),
            )
            .expect("create");
        assert_eq!(refused["isError"], true, "{p:?}: {refused}");
        assert!(
            refused.to_string().contains("the most is 32"),
            "{p:?}: {refused}"
        );
    }
}

#[test]
fn j497_workflow_validate_warns_over_32_steps_and_still_says_ok() {
    let home = xdg_temp();
    let dir = home.path().join("proj/.busfactory/workflows");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("wide.toml"), STEP.repeat(33)).unwrap();
    let out = common::busfactory(home.path(), &["workflow", "validate", "wide"]);
    let all = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        common::stderr(&out)
    );
    assert_eq!(out.status.code(), Some(0), "{all}");
    assert!(
        all.contains("33 steps") && all.contains("32") && all.contains("--max-workflow-steps"),
        "{all}"
    );
}

#[test]
fn j497_mcp_md_states_both_numbers_and_the_flag() {
    let md = fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/MCP.md"),
    )
    .unwrap();
    assert!(
        md.contains("--max-workflow-steps"),
        "the flag is not in docs/MCP.md"
    );
    let at = md.find("The text is at most").expect("the write rules");
    let rule = &md[at..md[at..].find('\n').map_or(md.len(), |n| at + n)];
    assert!(
        rule.contains("64 KiB")
            && rule.contains("32 steps")
            && rule.contains("--max-workflow-steps"),
        "{rule}"
    );
}
