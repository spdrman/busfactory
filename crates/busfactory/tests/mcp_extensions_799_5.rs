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
