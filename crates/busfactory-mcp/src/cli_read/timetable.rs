//! `timetable print`: the crontab line, launchd plist and systemd units of each `[[timetable]]`. It
//! installs nothing, starts nothing and writes no file.

use busfactory_core::config::{argv, crontab, env, launchd, systemd};
use rmcp::model::Tool;
use serde_json::{json, Value};

use super::{tool, Answer};
use crate::read::{failed, take};
use crate::Server;

pub(super) fn tools() -> Vec<Tool> {
    vec![tool(
        "timetable_print",
        "Renders one `[[timetable]]` (or every one) as a crontab line, a launchd plist and systemd units. Nothing is installed or written. `bin` is the absolute path of the busfactory binary the scheduler starts (this one by default).",
        json!({ "name": { "type": "string" }, "bin": { "type": "string" } }),
        &[],
        json!({ "timetables": { "type": "array", "items": { "type": "object" } } }),
        &["timetables"],
    )]
}

pub(super) fn call(server: &Server, name: &str, args: &Value) -> Answer {
    if name != "timetable_print" {
        return None;
    }
    Some(take(args, name, &["name", "bin"]).map(|map| {
        let loaded = match super::load_config(server) {
            Ok(l) => l,
            Err(e) => return failed(server, &e),
        };
        let bin = match map.get("bin").and_then(Value::as_str) {
            Some(b) => std::path::PathBuf::from(b),
            None => std::env::current_exe().unwrap_or_else(|_| "busfactory".into()),
        };
        if !bin.is_absolute() {
            return failed(
                server,
                &format!("bin {}: a scheduler needs an absolute path", bin.display()),
            );
        }
        let wanted = map.get("name").and_then(Value::as_str);
        let picked: Vec<_> = loaded
            .config
            .timetables
            .iter()
            .filter(|s| wanted.is_none_or(|n| n == s.name))
            .collect();
        if let (Some(n), true) = (wanted, picked.is_empty()) {
            return failed(server, &format!("no [[timetable]] named {n}"));
        }
        let mut rows = Vec::new();
        for s in picked {
            let cron = match s.cron_fields() {
                Ok(c) => c,
                Err(e) => return failed(server, &e),
            };
            let argv = argv(s, &bin.to_string_lossy());
            let (service, timer) = systemd(s, &argv, &cron);
            rows.push(json!({
                "name": s.name, "argv": argv, "env": env(s),
                "crontab": crontab(s, &argv), "launchd": launchd(s, &argv, &cron),
                "systemd": { "service": service, "timer": timer },
            }));
        }
        server.data_result(
            "the rendered timetables, nothing installed",
            json!({ "timetables": rows }),
        )
    }))
}
