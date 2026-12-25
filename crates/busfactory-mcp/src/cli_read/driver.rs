//! `driver show`, `driver where` and `driver stats`.

use busfactory_core::driver::def::to_json;
use busfactory_core::driver::discover::scope_dirs;
use busfactory_core::DriverName;
use rmcp::model::Tool;
use serde_json::{json, Value};

use super::{needs, take_n, tool, Answer};
use crate::read::{failed, take};
use crate::Server;

use crate::read::scope_name;

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "driver_show",
            "One driver definition in full: role, model, tools, skills, memory and prompt, as `busfactory driver show --json`.",
            json!({ "name": { "type": "string" } }),
            &["name"],
            json!({
                "name": { "type": "string" }, "scope": { "type": "string" }, "path": { "type": ["string", "null"] }, "description": { "type": "string" },
                // The rest are the frontmatter fields of the definition, left out when unset.
                "role": {}, "tools": {}, "disallowed_tools": {}, "model": {}, "account": {}, "permission_mode": {}, "max_turns": {}, "max_tokens_total": {}, "max_cost_usd": {}, "effort": {}, "skills": {}, "hooks": {}, "memory": {}, "background": {}, "isolation": {}, "omit_project_rules": {}, "color": {}, "checkpoints": {}, "navigator": {}, "initial_prompt": {}, "auto_compact_at": {}, "fallback": {}, "goal": {}, "done_when": {}, "done_retries": {}, "output_schema": {}, "prompt": {},
            }),
            &["name", "scope", "description"],
        ),
        tool(
            "driver_where",
            "The directories driver definitions are read from, project then user then built-in, and whether each exists.",
            json!({}),
            &[],
            json!({ "locations": { "type": "array", "items": { "type": "object" } } }),
            &["locations"],
        ),
        tool(
            "driver_stats",
            "Completed, partial and failed runs, turns and cost of one driver over its newest runs, from the saved sessions.",
            json!({ "name": { "type": "string" }, "last": { "type": "integer", "minimum": 1, "maximum": 1000 } }),
            &["name"],
            json!({ "driver": { "type": "string" }, "shifts": { "type": "integer" }, "completed": { "type": "integer" }, "partial": { "type": "integer" }, "failed": { "type": "integer" }, "other": { "type": "integer" }, "turns": { "type": "integer" }, "cost_usd": { "type": "number" } }),
            &["driver", "shifts", "completed", "partial", "failed", "other", "turns", "cost_usd"],
        ),
    ]
}

pub(super) fn call(server: &Server, name: &str, args: &Value) -> Answer {
    Some(match name {
        "driver_show" | "driver_stats" => (|| {
            // Both start from a name that has to be a known driver.
            let map = if name == "driver_show" { take(args, name, &["name"])? } else { take_n(args, name, &["name"], &["last"])? };
            let given = needs(&map, name, "name")?;
            let wanted = match DriverName::new(given) {
                Ok(n) => n,
                Err(e) => return Ok(failed(server, &e.to_string())),
            };
            let found = server.discovered();
            let Some(def) = found.drivers.get(&wanted) else {
                return Ok(failed(server, &format!("no driver named {wanted} (driver_list shows what exists)")));
            };
            if name == "driver_show" {
                let mut v = to_json(def);
                v["name"] = json!(def.name.as_str());
                v["scope"] = json!(scope_name(&def.source.scope));
                v["path"] = json!(def.source.path.as_ref().map(|p| server.shorten(&p.to_string_lossy())));
                v["description"] = json!(def.description);
                return Ok(server.data_result("a driver definition", v));
            }
            let last = map.get("last").and_then(Value::as_u64).map_or(20, |n| n.clamp(1, 1000) as u32);
            let stats = match super::sessions_index(server).and_then(|i| i.driver_stats(wanted.as_str(), last)) {
                Ok(s) => s,
                Err(e) => return Ok(failed(server, &format!("the saved sessions would not read: {e}"))),
            };
            Ok(server.data_result(
                "the shift statistics of a driver",
                json!({
                    "driver": wanted.as_str(), "shifts": stats.shifts, "completed": stats.completed, "partial": stats.partial,
                    "failed": stats.failed, "other": stats.shifts - stats.completed - stats.partial - stats.failed,
                    "turns": stats.turns, "cost_usd": stats.cost_usd,
                }),
            ))
        })(),
        "driver_where" => take(args, name, &[]).map(|_| {
            let mut rows = vec![];
            let dirs = scope_dirs(&server.project, Some(&server.config.join("drivers")), &[]);
            if !dirs.iter().any(|(s, _)| *s == busfactory_core::driver::Scope::Project) {
                rows.push(json!({ "scope": "project", "path": null, "exists": null }));
            }
            rows.extend(dirs.iter().map(|(s, d)| {
                json!({ "scope": scope_name(s), "path": server.shorten(&d.to_string_lossy()), "exists": d.is_dir() })
            }));
            rows.push(json!({ "scope": "builtin", "path": null, "exists": null }));
            server.data_result("where driver definitions are read from", json!({ "locations": rows }))
        }),
        _ => return None,
    })
}
