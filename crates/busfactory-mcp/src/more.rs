use std::time::{Duration, Instant};

use busfactory_core::config::edit;
use busfactory_core::persist::fs::write_atomic;
use busfactory_core::persist::paths::project_dir;
use busfactory_core::DriverName;
use rmcp::model::{CallToolResult, Tool, ToolAnnotations};
use rmcp::ErrorData;
use serde_json::{json, Value};

use crate::limits::{EVAL_WALL_SECS, RUNS_PER_MINUTE, WRITES_PER_MINUTE};
use crate::{arguments, schema, Server, DRAFT_2020_12};

pub(crate) const CAPS: [&str; 2] = ["driver-eval", "config-edit"];

pub(crate) fn is_tool(name: &str) -> bool {
    matches!(name, "driver_eval" | "config_edit")
}

pub(crate) fn tools() -> Vec<Tool> {
    let object = |properties: Value, required: &[&str]| {
        schema(json!({
            "$schema": DRAFT_2020_12,
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        }))
    };
    let open = schema(json!({ "$schema": DRAFT_2020_12, "type": "object" }));
    vec![
        Tool::new(
            "driver_eval",
            format!(
                "Runs every case in .busfactory/evals/<name>/ against the driver, each one a run of it followed by its done_when command, and answers the scorecard busfactory --json driver eval prints. The runs cost what the driver costs, so it asks first. Needs --allow {}.",
                CAPS[0]
            ),
            object(
                json!({ "name": { "type": "string" }, "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 300 } }),
                &["name"],
            ),
        )
        .with_raw_output_schema(open.clone())
        .with_annotations(
            ToolAnnotations::new().read_only(false).destructive(false).idempotent(false).open_world(true),
        ),
        Tool::new(
            "config_edit",
            format!(
                "Sets one setting of the user config.toml, keeping the rest of the file as it is: key is table.name in ui, persist or memory, and value a flag, a number, text or a list of text. It cannot touch permissions, MCP capabilities, tools, hooks, accounts, providers, limits or paths, and the result has to load. Needs --allow {}.",
                CAPS[1]
            ),
            object(json!({ "key": { "type": "string" }, "value": {} }), &["key", "value"]),
        )
        .with_raw_output_schema(open)
        .with_annotations(
            ToolAnnotations::new().read_only(false).destructive(true).idempotent(true).open_world(false),
        ),
    ]
}

impl Server {
    pub(crate) fn more_tool(
        &self,
        name: &str,
        args: &Value,
        now: Instant,
    ) -> Result<CallToolResult, ErrorData> {
        if name == "config_edit" {
            return self.config_edit(args, now);
        }
        let map = arguments(name, args, &["name"], &["timeout_secs"])?;
        let wrong = |key: &str, want: &str| {
            ErrorData::invalid_params(format!("{name}: {key} must be {want}"), None)
        };
        let given = map["name"]
            .as_str()
            .ok_or_else(|| wrong("name", "a string"))?;
        let timeout = match map.get("timeout_secs") {
            None => 120,
            Some(v) => v
                .as_u64()
                .filter(|n| (1..=300).contains(n))
                .ok_or_else(|| wrong("timeout_secs", "a whole number from 1 to 300"))?,
        };
        let wanted = match DriverName::new(given) {
            Ok(n) => n,
            Err(e) => return Ok(self.fail(e.to_string())),
        };
        if !self.discovered().drivers.contains_key(&wanted) {
            return Ok(self.fail(format!(
                "no driver named {wanted} (driver_list shows what exists)"
            )));
        }
        let cases = project_dir(&self.project)
            .join("evals")
            .join(wanted.as_str());
        let has_cases = std::fs::read_dir(&cases)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.path().extension().is_some_and(|x| x == "toml"));
        if !has_cases {
            return Ok(self.fail(format!(
                "no *.toml cases in .busfactory/evals/{wanted}, so nothing was started"
            )));
        }
        let limited = self
            .run_limiter
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take(now);
        if let Err(secs) = limited {
            return Ok(self.fail(format!(
                "rate limit: at most {RUNS_PER_MINUTE} run starts a minute, try again in {secs} s"
            )));
        }
        let argv = [
            "driver",
            "eval",
            wanted.as_str(),
            "--timeout",
            &timeout.to_string(),
        ]
        .map(str::to_owned);
        let done = match self.child_json(&argv, Duration::from_secs(EVAL_WALL_SECS)) {
            Ok(done) => done,
            Err(why) => return Ok(self.fail(why)),
        };
        if !matches!(done.code, 0 | 1) {
            return Ok(self.fail(format!(
                "busfactory driver eval failed, exit {}: {}",
                done.code,
                done.stderr.trim()
            )));
        }
        Ok(match done.json() {
            Ok(card) => self.done(card),
            Err(why) => self.fail(why),
        })
    }

    fn config_edit(&self, args: &Value, now: Instant) -> Result<CallToolResult, ErrorData> {
        let map = arguments("config_edit", args, &["key", "value"], &[])?;
        let key = map["key"]
            .as_str()
            .ok_or_else(|| ErrorData::invalid_params("config_edit: key must be a string", None))?;
        let value = &map["value"];
        let shown = format!("{key} {value}");
        if self.redactor.redact(&shown) != shown {
            return Ok(self.fail("the value looks like a credential, so nothing was written: a credential never goes in the config through here"));
        }
        let limited = self
            .write_limiter
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take(now);
        if let Err(secs) = limited {
            return Ok(self.fail(format!(
                "rate limit: at most {WRITES_PER_MINUTE} writes a minute, try again in {secs} s"
            )));
        }
        let _held = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let file = self.paths.config_file();
        let text = match std::fs::read_to_string(&file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Ok(self.fail(format!("the config would not read: {e}"))),
        };
        let edited = match edit::set(&text, key, value) {
            Ok(edited) => edited,
            Err(why) => return Ok(self.fail(why)),
        };
        if let Some(dir) = file.parent() {
            if let Err(e) = std::fs::create_dir_all(dir) {
                return Ok(self.fail(format!("the config would not be written: {e}")));
            }
        }
        if let Err(e) = write_atomic(&file, &edited) {
            return Ok(self.fail(format!("the config would not be written: {e}")));
        }
        Ok(self.done(json!({
            "key": key,
            "value": value,
            "file": self.shorten(&file.to_string_lossy()),
            "changed": edited != text,
        })))
    }
}
