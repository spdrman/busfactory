//! `doctor` and `version`. The doctor here checks what a read can: the build, the config and the
//! directories. It does not ask the keychain or a provider anything.

use rmcp::model::Tool;
use serde_json::{json, Value};

use super::{tool, Answer};
use crate::read::take;
use crate::Server;

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "doctor",
            "Checks the install and the config: the build, whether the config loads, and the directories busfactory keeps things in. It reads no credential and calls no provider.",
            json!({}),
            &[],
            json!({ "checks": { "type": "array", "items": { "type": "object", "properties": { "name": { "type": "string" }, "ok": { "type": "boolean" }, "detail": { "type": "string" } }, "required": ["name", "ok", "detail"] } } }),
            &["checks"],
        ),
        tool("version", "The version of the busfactory this server is part of.", json!({}), &[], json!({ "version": { "type": "string" } }), &["version"]),
    ]
}

pub(super) fn call(server: &Server, name: &str, args: &Value) -> Answer {
    if !matches!(name, "doctor" | "version") {
        return None;
    }
    Some(take(args, name, &[]).map(|_| {
        if name == "version" {
            return server.data_result(
                "the version",
                json!({ "version": env!("CARGO_PKG_VERSION") }),
            );
        }
        let os = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        let config = match super::load_config(server) {
            Ok(l) => (
                "config",
                true,
                format!(
                    "{} ok, {} warnings",
                    server.shorten(&server.paths.config_file().to_string_lossy()),
                    l.warnings.len()
                ),
            ),
            Err(e) => ("config", false, server.shorten(&e)),
        };
        let dirs = [
            ("config", &server.paths.config),
            ("data", &server.paths.data),
            ("state", &server.paths.state),
        ];
        let missing: Vec<&str> = dirs
            .iter()
            .filter(|(_, d)| !d.is_dir())
            .map(|(n, _)| *n)
            .collect();
        let dirs = (
            "dirs",
            true,
            if missing.is_empty() {
                "config, data and state exist".to_owned()
            } else {
                format!("not made yet: {}", missing.join(", "))
            },
        );
        let checks: Vec<Value> = [
            (
                "build",
                true,
                format!("{} on {os}", env!("CARGO_PKG_VERSION")),
            ),
            config,
            dirs,
        ]
        .into_iter()
        .map(|(name, ok, detail)| json!({ "name": name, "ok": ok, "detail": detail }))
        .collect();
        server.data_result("the checks of the install", json!({ "checks": checks }))
    }))
}
