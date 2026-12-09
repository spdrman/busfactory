//! `config path`, `config show` and `config validate`.

use rmcp::model::Tool;
use serde_json::{json, Value};

use super::{tool, Answer};
use crate::read::{failed, take};
use crate::Server;

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "config_path",
            "Where the user config and the project settings live.",
            json!({}),
            &[],
            json!({ "user": { "type": "string" }, "project": { "type": "string" } }),
            &["user", "project"],
        ),
        tool(
            "config_show",
            "The merged user and project config, with the warnings the load gave.",
            json!({}),
            &[],
            json!({ "config": { "type": "object" }, "warnings": { "type": "array", "items": { "type": "string" } } }),
            &["config", "warnings"],
        ),
        tool(
            "config_validate",
            "Checks the user and project files. `ok` is false with the reason in `error` when one does not load; a file that loads can still have warnings.",
            json!({}),
            &[],
            json!({ "ok": { "type": "boolean" }, "warnings": { "type": "array", "items": { "type": "string" } }, "error": { "type": "string" } }),
            &["ok", "warnings"],
        ),
    ]
}

pub(super) fn call(server: &Server, name: &str, args: &Value) -> Answer {
    if !matches!(name, "config_path" | "config_show" | "config_validate") {
        return None;
    }
    Some(take(args, name, &[]).map(|_| {
        let shown = |p: &std::path::Path| server.shorten(&p.to_string_lossy());
        if name == "config_path" {
            let project =
                busfactory_core::persist::paths::project_dir(&server.project).join("settings.toml");
            return server.data_result(
                "where the config lives",
                json!({ "user": shown(&server.paths.config_file()), "project": shown(&project) }),
            );
        }
        match (super::load_config(server), name) {
            (Ok(l), "config_show") => server.data_result(
                "the merged config",
                json!({ "config": l.config, "warnings": l.warnings }),
            ),
            (Ok(l), _) => server.data_result(
                "the result of checking the config",
                json!({ "ok": true, "warnings": l.warnings }),
            ),
            (Err(e), "config_show") => failed(server, &e),
            (Err(e), _) => server.data_result(
                "the result of checking the config",
                json!({ "ok": false, "warnings": [], "error": server.shorten(&e) }),
            ),
        }
    }))
}
