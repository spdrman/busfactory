#![cfg(unix)]

mod common;

use std::path::{Path, PathBuf};

use busfactory_testkit::xdg_temp;
use common::busfactory;
use common::mcp_client::{McpClient, Protocol};
use serde_json::{json, Value};

const ID: &str = "org.thirdparty.busfactory.mycli";

fn package(dst: &Path) -> PathBuf {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/extensions/template");
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap().flatten() {
            let (a, b) = (e.path(), to.join(e.file_name()));
            if a.is_dir() {
                copy(&a, &b);
            } else {
                std::fs::copy(&a, &b).unwrap();
            }
        }
    }
    copy(&src, dst);
    let m = dst.join("busfactory-extension.toml");
    let body = std::fs::read_to_string(&m)
        .unwrap()
        .replace("org.example.busfactory.examplecli", ID);
    std::fs::write(&m, body).unwrap();
    dst.to_owned()
}

fn cli(home: &Path, args: &[&str]) -> Value {
    let mut all = vec!["--json", "extensions"];
    all.extend_from_slice(args);
    let out = busfactory(home, &all);
    assert!(out.status.success(), "{}", common::stderr(&out));
    serde_json::from_slice(&out.stdout).unwrap_or(Value::Null)
}

#[test]
fn j799_5_list_and_search_over_mcp_are_what_the_cli_prints_for_json() {
    for p in Protocol::BOTH {
        let home = xdg_temp();
        let dir = package(&home.path().join("src"));
        let out = busfactory(
            home.path(),
            &["extensions", "publish", dir.to_str().unwrap()],
        );
        assert!(out.status.success(), "{}", common::stderr(&out));
        let installed = busfactory(home.path(), &["extensions", "install", ID]);
        assert!(installed.status.success(), "{}", common::stderr(&installed));

        let mut c = McpClient::start(home.path(), p, &["--allow", "tools", "--confirm", "never"]);
        let list = c.call("extension_list", json!({})).unwrap();
        assert_eq!(
            list["structuredContent"],
            cli(home.path(), &["list"]),
            "{p:?}"
        );
        let search = c
            .call("extension_search", json!({"query": "mycli"}))
            .unwrap();
        assert_eq!(
            search["structuredContent"]["extensions"],
            cli(home.path(), &["search", "mycli"]),
            "{p:?}"
        );
    }
}

#[test]
fn j799_5_a_disable_over_mcp_is_what_the_cli_then_lists() {
    let home = xdg_temp();
    let dir = package(&home.path().join("src"));
    assert!(busfactory(
        home.path(),
        &["extensions", "publish", dir.to_str().unwrap()]
    )
    .status
    .success());
    assert!(busfactory(home.path(), &["extensions", "install", ID])
        .status
        .success());
    assert!(busfactory(home.path(), &["extensions", "enable", ID])
        .status
        .success());
    let mut c = McpClient::start(
        home.path(),
        Protocol::V2025_11_25,
        &["--allow", "tools", "--confirm", "never"],
    );
    c.call("extension_disable", json!({"id": ID})).unwrap();
    c.call("extension_pin", json!({"id": ID})).unwrap();
    let listed = cli(home.path(), &["list"]);
    assert_eq!(listed["extensions"][ID]["disabled"], true);
    assert_eq!(listed["extensions"][ID]["pinned"], true);
}

fn publish_version(home: &Path, version: &str) {
    let dir = package(&home.join(format!("src-{version}")));
    let m = dir.join("busfactory-extension.toml");
    let body = std::fs::read_to_string(&m).unwrap().replacen(
        "version = \"0.1.0\"",
        &format!("version = \"{version}\""),
        1,
    );
    std::fs::write(&m, body).unwrap();
    let out = busfactory(home, &["extensions", "publish", dir.to_str().unwrap()]);
    assert!(out.status.success(), "{}", common::stderr(&out));
}

#[test]
fn j818b_a_version_published_between_the_question_and_the_yes_is_not_installed_on_either_protocol()
{
    for protocol in Protocol::BOTH {
        let home = xdg_temp();
        publish_version(home.path(), "0.1.0");
        let mut cmd = common::mcp_client::mcp_command(home.path(), &["--allow", "tools"]);
        cmd.env_remove("DEPOT_CONFIG");
        let mut c = McpClient::spawn(cmd, protocol, home.path());
        c.capabilities = json!({ "elicitation": { "form": {} } });
        if protocol == Protocol::V2025_11_25 {
            c.initialize_legacy().unwrap();
        }
        let args = json!({ "spec": ID });
        let root = home.path().to_owned();
        let reply = match protocol {
            Protocol::V2026_07_28 => {
                let first = c.call("extension_install", args.clone()).unwrap();
                assert_eq!(first["resultType"], "input_required", "{first}");
                publish_version(&root, "0.3.0");
                c.request(
                    "tools/call",
                    json!({
                        "name": "extension_install", "arguments": args,
                        "requestState": first["requestState"],
                        "inputResponses": { "confirm": { "action": "accept", "content": { "name": ID } } },
                    }),
                )
                .unwrap()
            }
            Protocol::V2025_11_25 => {
                c.answer_elicitation = Some(Box::new(move |_| {
                    publish_version(&root, "0.3.0");
                    json!({ "action": "accept", "content": { "name": ID } })
                }));
                c.call("extension_install", args).unwrap()
            }
        };
        let list = cli(home.path(), &["list"]);
        let shown = list.to_string();
        assert!(
            !shown.contains("0.3.0"),
            "{protocol:?}: installed what was not shown: {shown}\n{reply}"
        );
        c.finish();
    }
}
