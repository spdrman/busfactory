mod common;

use std::time::Instant;

use busfactory_core::mcp_caps::{client_can, ALL};
use busfactory_core::mcp_tools::{by_name, Confirmation, Needs, TABLE};
use busfactory_core::Redactor;
use busfactory_extension::registry::Registry;
use busfactory_extension::store::Store;
use busfactory_mcp::Caps;
use rmcp::model::{ElicitResult, ElicitationAction, Implementation};
use serde_json::{json, Value};

const ID: &str = "org.thirdparty.busfactory.mycli";

const ALL_EXTENSION_TOOLS: [&str; 12] = [
    "extension_search",
    "extension_install",
    "extension_verify",
    "extension_list",
    "extension_update",
    "extension_enable",
    "extension_disable",
    "extension_pin",
    "extension_unpin",
    "extension_rollback",
    "extension_remove",
    "extension_publish",
];

const ASKS_FIRST: [&str; 5] = [
    "extension_install",
    "extension_update",
    "extension_enable",
    "extension_rollback",
    "extension_remove",
];

fn server(on: bool) -> (busfactory_mcp::Server, busfactory_testkit::Xdg) {
    let mut caps = Caps::default();
    if on {
        caps.allow("tools").unwrap();
    }
    common::server(caps, Redactor::new())
}

fn server_quiet(on: bool) -> (busfactory_mcp::Server, busfactory_testkit::Xdg) {
    let (s, home) = server(on);
    let s = s.with_confirm(busfactory_mcp::ConfirmConfig {
        elicit: false,
        ..busfactory_mcp::ConfirmConfig::default()
    });
    (s, home)
}

fn call(
    s: &busfactory_mcp::Server,
    name: &str,
    args: Value,
) -> Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
    let client = Implementation::new("claude-code", "1");
    s.call(
        Some(&client),
        name,
        args.as_object().cloned(),
        Instant::now(),
    )
}

fn ok(s: &busfactory_mcp::Server, name: &str, args: Value) -> Value {
    let r = call(s, name, args).unwrap();
    assert_ne!(r.is_error, Some(true), "{name}: {r:?}");
    r.structured_content.expect("structured content")
}

fn refused(s: &busfactory_mcp::Server, name: &str, args: Value) -> String {
    match call(s, name, args) {
        Ok(r) => {
            assert_eq!(r.is_error, Some(true), "{name} was not refused: {r:?}");
            serde_json::to_string(&r.content).unwrap()
        }
        Err(e) => e.message.to_string(),
    }
}

fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            copy_tree(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

fn package(home: &busfactory_testkit::Xdg, version: &str) -> std::path::PathBuf {
    let template =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/extensions/template");
    let dir = home.path().join(format!("src-{version}"));
    copy_tree(&template, &dir);
    let m = dir.join("busfactory-extension.toml");
    let body = std::fs::read_to_string(&m)
        .unwrap()
        .replace("org.example.busfactory.examplecli", ID)
        .replacen(
            "version = \"0.1.0\"",
            &format!("version = \"{version}\""),
            1,
        );
    std::fs::write(&m, body).unwrap();
    dir
}

fn registry_dir(home: &busfactory_testkit::Xdg) -> std::path::PathBuf {
    home.paths.config.join("extension-registry")
}

fn publish(home: &busfactory_testkit::Xdg, version: &str) -> String {
    Registry::publish(&registry_dir(home), &package(home, version))
        .unwrap()
        .hash
}

fn store(home: &busfactory_testkit::Xdg) -> Store {
    Store::open(&home.paths.data.join("extensions"))
}

fn state(home: &busfactory_testkit::Xdg) -> Value {
    serde_json::to_value(store(home).state().unwrap()).unwrap()
}

fn index(home: &busfactory_testkit::Xdg) -> String {
    std::fs::read_to_string(registry_dir(home).join("busfactory-registry.json")).unwrap_or_default()
}

fn names(s: &busfactory_mcp::Server) -> Vec<String> {
    s.tools().iter().map(|t| t.name.to_string()).collect()
}

fn installed(home: &busfactory_testkit::Xdg, s: &busfactory_mcp::Server, version: &str) -> String {
    let hash = publish(home, version);
    ok(
        s,
        "extension_install",
        json!({"spec": format!("{ID}@{version}")}),
    );
    hash
}

#[test]
fn j799_5_every_extension_tool_is_hidden_without_tools_and_listed_with_it() {
    let (off, _a) = server(false);
    let (on, _b) = server(true);
    for t in ALL_EXTENSION_TOOLS {
        assert!(
            !names(&off).contains(&t.to_owned()),
            "{t} listed with tools off"
        );
        assert!(
            names(&on).contains(&t.to_owned()),
            "{t} missing with tools on"
        );
        let e = call(&off, t, json!({})).expect_err(t);
        assert_eq!(e.code.0, -32602, "{t}");
        assert!(e.message.contains("/mcp allow tools"), "{t}: {}", e.message);
    }
}

#[test]
fn j799_5_every_extension_tool_names_a_capability_the_keyboard_can_switch_on() {
    for t in ALL_EXTENSION_TOOLS {
        let row = by_name(t).unwrap_or_else(|| panic!("{t} has no row"));
        let Needs::Cap(cap) = row.needs else {
            panic!("{t} needs {:?}", row.needs)
        };
        assert!(ALL.contains(&cap), "{t} needs {cap}, which is not in ALL");
        assert!(
            !client_can(cap),
            "{t}: a client must not switch {cap} on for itself"
        );
    }
}

#[test]
fn j799_5_the_tools_that_run_or_change_foreign_code_ask_first_and_the_others_do_not() {
    for t in ALL_EXTENSION_TOOLS {
        let row = by_name(t).unwrap();
        let asks = ASKS_FIRST.contains(&t);
        assert_eq!(row.confirmation != Confirmation::None, asks, "{t}");
    }
}

#[test]
fn j799_5_the_form_names_the_source_the_digest_and_what_the_package_lets_the_host_run() {
    let (s, home) = server(true);
    let hash = installed(&home, &s, "0.1.0");
    publish(&home, "0.2.0");
    let source = registry_dir(&home).display().to_string();
    for (tool, args) in [
        ("extension_install", json!({"spec": ID})),
        ("extension_update", json!({"id": ID})),
        ("extension_enable", json!({"id": ID, "digest": hash})),
        ("extension_remove", json!({"id": ID})),
    ] {
        let form = s
            .confirmation_form(tool, &args)
            .unwrap_or_else(|| panic!("{tool}: no form"));
        let said = serde_json::to_string(&form).unwrap();
        assert!(said.contains(ID), "{tool}: {said}");
        assert!(said.contains("digest"), "{tool}: {said}");
        if tool != "extension_remove" {
            assert!(
                said.contains(&source),
                "{tool} does not say where it comes from: {said}"
            );
            assert!(
                said.contains("argv"),
                "{tool} does not say what it lets the host run: {said}"
            );
        }
    }
    let form = s
        .confirmation_form("extension_enable", &json!({"id": ID, "digest": hash}))
        .unwrap();
    assert!(
        serde_json::to_string(&form).unwrap().contains(&hash),
        "the digest the enable would match"
    );
    let decline = ElicitResult::new(ElicitationAction::Decline);
    for tool in ASKS_FIRST {
        let args = json!({"id": ID, "spec": ID, "digest": hash});
        assert!(
            s.confirmation_check(tool, &args, &decline).is_err(),
            "{tool}"
        );
    }
}

#[test]
fn j799_5_list_returns_what_the_cli_prints_for_json() {
    let (s, home) = server(true);
    assert_eq!(ok(&s, "extension_list", json!({})), state(&home));
    installed(&home, &s, "0.1.0");
    let listed = ok(&s, "extension_list", json!({}));
    assert_eq!(listed, state(&home));
    assert_eq!(listed["extensions"][ID]["disabled"], true);
}

#[test]
fn j799_5_search_returns_the_registry_entries_the_cli_lists() {
    let (s, home) = server(true);
    publish(&home, "0.1.0");
    publish(&home, "0.2.0");
    let want = Registry::open(&registry_dir(&home)).unwrap();
    let rows: Vec<Value> = want
        .search("mycli")
        .iter()
        .map(|e| serde_json::to_value(e).unwrap())
        .collect();
    assert_eq!(
        ok(&s, "extension_search", json!({"query": "mycli"}))["extensions"],
        json!(rows)
    );
    assert_eq!(rows[0]["version"], "0.2.0");
}

#[test]
fn j799_5_enable_needs_the_digest_the_package_has_and_refusals_change_nothing() {
    let (s, home) = server_quiet(true);
    let hash = installed(&home, &s, "0.1.0");
    let before = state(&home);

    let e = call(&s, "extension_enable", json!({"id": ID})).expect_err("no digest");
    assert_eq!(e.code.0, -32602);
    assert!(refused(
        &s,
        "extension_enable",
        json!({"id": ID, "digest": "sha256:0000"})
    )
    .contains(&hash));
    assert!(refused(
        &s,
        "extension_enable",
        json!({"id": "org.nobody.nothing", "digest": hash})
    )
    .contains("not installed"));
    assert_eq!(state(&home), before);

    let on = ok(&s, "extension_enable", json!({"id": ID, "digest": hash}));
    assert_eq!(
        (
            on["id"].as_str(),
            on["enabled"].clone(),
            on["hash"].as_str()
        ),
        (Some(ID), json!(true), Some(hash.as_str()))
    );
    assert_eq!(state(&home)["extensions"][ID]["disabled"], false);
}

#[test]
fn j799_5_a_revoked_extension_is_not_enabled() {
    let (s, home) = server_quiet(true);
    let hash = installed(&home, &s, "0.1.0");
    std::fs::write(
        home.paths.config.join("extension-policy.toml"),
        format!("[[revoke]]\nid = \"{ID}\"\nreason = \"withdrawn\"\n"),
    )
    .unwrap();
    let before = state(&home);
    let said = refused(&s, "extension_enable", json!({"id": ID, "digest": hash}));
    assert!(said.contains("withdrawn"), "{said}");
    assert_eq!(
        state(&home)["extensions"][ID]["disabled"],
        before["extensions"][ID]["disabled"]
    );
    assert_eq!(state(&home)["extensions"][ID]["disabled"], true);
}

#[test]
fn j799_5_disable_pin_and_unpin_flip_one_flag_and_an_unknown_id_changes_nothing() {
    let (s, home) = server_quiet(true);
    let hash = installed(&home, &s, "0.1.0");
    ok(&s, "extension_enable", json!({"id": ID, "digest": hash}));
    let flag = |k: &str| state(&home)["extensions"][ID][k].clone();

    ok(&s, "extension_disable", json!({"id": ID}));
    assert_eq!(flag("disabled"), true);
    ok(&s, "extension_pin", json!({"id": ID}));
    assert_eq!(flag("pinned"), true);
    publish(&home, "0.2.0");
    let said = refused(&s, "extension_update", json!({"id": ID}));
    assert!(said.to_lowercase().contains("pin"), "{said}");
    assert_eq!(flag("active"), "0.1.0");
    ok(&s, "extension_unpin", json!({"id": ID}));
    assert_eq!(flag("pinned"), false);

    let before = state(&home);
    for t in ["extension_disable", "extension_pin", "extension_unpin"] {
        refused(&s, t, json!({"id": "org.nobody.nothing"}));
    }
    assert_eq!(state(&home), before);
}

#[test]
fn j799_5_rollback_goes_back_one_version_and_with_nothing_before_it_changes_nothing() {
    let (s, home) = server(true);
    installed(&home, &s, "0.1.0");
    let before = state(&home);
    refused(&s, "extension_rollback", json!({"id": ID}));
    assert_eq!(state(&home), before);

    publish(&home, "0.2.0");
    ok(&s, "extension_update", json!({"id": ID}));
    assert_eq!(state(&home)["extensions"][ID]["active"], "0.2.0");
    let back = ok(&s, "extension_rollback", json!({"id": ID}));
    assert_eq!(back["version"], "0.1.0");
    assert_eq!(state(&home)["extensions"][ID]["active"], "0.1.0");
    refused(&s, "extension_rollback", json!({"id": ID}));
}

#[test]
fn j799_5_publish_adds_a_package_to_the_registry_and_a_bad_directory_changes_nothing() {
    let (s, home) = server(true);
    let dir = package(&home, "0.1.0");
    let done = ok(
        &s,
        "extension_publish",
        json!({"dir": dir.display().to_string()}),
    );
    assert_eq!(
        (done["id"].as_str(), done["version"].as_str()),
        (Some(ID), Some("0.1.0"))
    );
    let entry = Registry::open(&registry_dir(&home))
        .unwrap()
        .find(ID, None)
        .unwrap()
        .clone();
    assert_eq!(done["hash"], entry.hash);

    let before = index(&home);
    refused(
        &s,
        "extension_publish",
        json!({"dir": dir.display().to_string()}),
    );
    let empty = home.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    refused(
        &s,
        "extension_publish",
        json!({"dir": empty.display().to_string()}),
    );
    refused(
        &s,
        "extension_publish",
        json!({"dir": home.path().join("missing").display().to_string()}),
    );
    assert_eq!(index(&home), before);
}

#[test]
fn j799_5_remove_deletes_the_installed_files_and_an_unknown_id_changes_nothing() {
    let (s, home) = server(true);
    installed(&home, &s, "0.1.0");
    let before = state(&home);
    refused(&s, "extension_remove", json!({"id": "org.nobody.nothing"}));
    assert_eq!(state(&home), before);
    ok(&s, "extension_remove", json!({"id": ID}));
    assert!(state(&home)["extensions"].as_object().unwrap().is_empty());
}

#[test]
fn j799_5_no_extension_tool_takes_a_secret_or_a_way_around_the_digest() {
    let (s, home) = server(true);
    let hash = installed(&home, &s, "0.1.0");
    for t in ALL_EXTENSION_TOOLS {
        let (s, _fresh) = server_quiet(true);
        for extra in [
            "token", "key", "password", "secret", "accept", "force", "approved",
        ] {
            let e = call(
                &s,
                t,
                json!({"id": ID, "spec": ID, "query": ID, "dir": "/", "digest": hash, extra: "sk-test-0123456789abcdef"}),
            );
            assert!(e.is_err(), "{t} took {extra}");
        }
    }
    let said = refused(
        &s,
        "extension_install",
        json!({"spec": "sk-ant-api03-0123456789abcdefghijklmnopqrstuvwxyz"}),
    );
    assert!(
        !said.contains("0123456789abcdefghijklmnopqrstuvwxyz"),
        "{said}"
    );
    let audit = std::fs::read_dir(home.paths.state.join("logs/mcp"))
        .unwrap()
        .flatten()
        .map(|f| std::fs::read_to_string(f.path()).unwrap())
        .collect::<String>();
    assert!(
        !audit.contains("0123456789abcdefghijklmnopqrstuvwxyz"),
        "{audit}"
    );
}

#[test]
fn j799_5_the_installed_extension_checks_still_run_before_enable() {
    let (s, home) = server_quiet(true);
    let hash = installed(&home, &s, "0.1.0");
    let files = home.paths.data.join("extensions");
    let tampered = walk(&files)
        .into_iter()
        .find(|p| p.ends_with("busfactory-extension.toml"))
        .expect("an installed manifest");
    let body = std::fs::read_to_string(&tampered).unwrap();
    std::fs::write(&tampered, format!("{body}\n# edited\n")).unwrap();
    let said = refused(&s, "extension_enable", json!({"id": ID, "digest": hash}));
    assert!(!said.is_empty());
    assert_eq!(state(&home)["extensions"][ID]["disabled"], true);
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut v = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            v.extend(walk(&p));
        } else {
            v.push(p);
        }
    }
    v
}

#[test]
fn j799_5_no_tool_that_changes_an_account_is_ever_listed() {
    let mut caps = Caps::default();
    for cap in ALL {
        caps.allow(cap).unwrap();
    }
    let (s, _home) = common::server(caps, Redactor::new());
    let listed: Vec<String> = names(&s)
        .into_iter()
        .filter(|n| n.contains("account") || n.contains("credential"))
        .collect();
    assert_eq!(listed, ["account_list"]);
    let rows: Vec<&str> = TABLE
        .iter()
        .map(|r| r.name)
        .filter(|n| {
            n.contains("account")
                || n.contains("credential")
                || n.contains("login")
                || n.contains("revoke")
        })
        .collect();
    assert_eq!(rows, ["account_list"]);
    for t in s.tools() {
        let schema = serde_json::to_string(&t.input_schema).unwrap();
        assert!(
            !schema.contains("api_key")
                && !schema.contains("\"secret\"")
                && !schema.contains("password"),
            "{} takes a credential: {schema}",
            t.name
        );
    }
}

#[test]
fn j818_the_form_says_whether_the_program_is_on_the_allowlist_and_which_way() {
    let (s, home) = server(true);
    publish(&home, "0.1.0");
    let said = |spec: &str| {
        serde_json::to_string(
            &s.confirmation_form("extension_install", &json!({ "spec": spec }))
                .unwrap_or_else(|| panic!("{spec}: no form")),
        )
        .unwrap()
    };
    let off = said(&format!("{ID}@0.1.0"));
    assert!(
        off.contains("not on the host's allowlist, so it will not run"),
        "{off}"
    );
    assert!(!off.contains("(on the host's allowlist)"), "{off}");

    let dir = package(&home, "0.2.0");
    let manifest = dir.join("busfactory-extension.toml");
    let body = std::fs::read_to_string(&manifest)
        .unwrap()
        .replace(
            "executable_candidates = [\"examplecli\"]",
            "executable_candidates = [\"claude\"]",
        )
        .replace("argv = [\"run\", \"--json\"]", "argv = [\"status\"]")
        .replace(
            "[[execution.optional]]\nflag = \"--usage\"\ncapability = \"usage_report\"\n",
            "",
        );
    std::fs::write(&manifest, body).unwrap();
    Registry::publish(&registry_dir(&home), &dir).unwrap();
    let on = said(&format!("{ID}@0.2.0"));
    assert!(
        on.contains("program \\\"claude\\\" (on the host's allowlist)"),
        "{on}"
    );
    assert!(!on.contains("so it will not run"), "{on}");
}

#[test]
fn j818_a_registry_that_changed_after_the_question_is_not_what_was_approved() {
    let (s, home) = server(true);
    publish(&home, "0.1.0");
    let client = Implementation::new("claude-code", "1");
    let args = json!({ "spec": ID });
    let state = s
        .confirmation_ask("extension_install", &args, Some(&client))
        .expect("a form")
        .request_state
        .expect("a state");
    let same = s
        .confirmation_resume("extension_install", &args, Some(&client), &state, None)
        .unwrap_err();
    assert!(same.contains("no answer"), "{same}");

    let state = s
        .confirmation_ask("extension_install", &args, Some(&client))
        .expect("a form")
        .request_state
        .expect("a state");
    publish(&home, "0.2.0");
    let changed = s
        .confirmation_resume("extension_install", &args, Some(&client), &state, None)
        .unwrap_err();
    assert!(changed.contains("not valid"), "{changed}");
}

fn approve(s: &busfactory_mcp::Server, tool: &str, args: &Value) -> busfactory_mcp::Approved {
    let client = Implementation::new("claude-code", "1");
    let asked = s
        .confirmation_ask(tool, args, Some(&client))
        .expect("a question");
    let yes = ElicitResult::new(ElicitationAction::Accept).with_content(json!({ "name": ID }));
    let answers = std::collections::BTreeMap::from([(
        "confirm".to_owned(),
        serde_json::to_value(yes).unwrap(),
    )]);
    s.confirmation_resume(
        tool,
        args,
        Some(&client),
        &asked.request_state.unwrap(),
        Some(&answers),
    )
    .expect("approved")
}

fn run_approved(
    s: &busfactory_mcp::Server,
    approved: busfactory_mcp::Approved,
) -> rmcp::model::CallToolResult {
    let client = Implementation::new("claude-code", "1");
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(s.call_approved(Some(&client), None, approved, Instant::now()))
        .unwrap()
}

#[test]
fn an_approved_install_runs_the_version_that_was_shown_and_not_the_newest_818c() {
    let (s, home) = server(true);
    publish(&home, "0.1.0");
    let args = json!({ "spec": ID });
    let approved = approve(&s, "extension_install", &args);
    publish(&home, "0.3.0");
    let done = run_approved(&s, approved);
    assert_ne!(done.is_error, Some(true), "{done:?}");
    assert_eq!(state(&home)["extensions"][ID]["active"], "0.1.0");
}

#[test]
fn an_approved_update_refuses_when_the_registry_moved_on_after_the_form_818c() {
    let (s, home) = server(true);
    installed(&home, &s, "0.1.0");
    publish(&home, "0.2.0");
    let args = json!({ "id": ID });
    let approved = approve(&s, "extension_update", &args);
    publish(&home, "0.3.0");
    let done = run_approved(&s, approved);
    assert_eq!(done.is_error, Some(true), "{done:?}");
    assert_eq!(state(&home)["extensions"][ID]["active"], "0.1.0");
}

#[test]
fn a_form_that_cannot_be_shown_cannot_be_approved_818c() {
    let (s, _home) = server(true);
    for (tool, args) in [
        (
            "extension_install",
            json!({ "spec": "org.nobody.busfactory.none" }),
        ),
        (
            "extension_update",
            json!({ "id": "org.nobody.busfactory.none" }),
        ),
        (
            "extension_rollback",
            json!({ "id": "org.nobody.busfactory.none" }),
        ),
        (
            "extension_remove",
            json!({ "id": "org.nobody.busfactory.none" }),
        ),
        (
            "extension_enable",
            json!({ "id": "org.nobody.busfactory.none", "digest": "sha256-tree-v1:00" }),
        ),
    ] {
        assert!(s.confirmation_form(tool, &args).is_none(), "{tool}");
        assert!(s.confirmation_ask(tool, &args, None).is_none(), "{tool}");
    }
}
