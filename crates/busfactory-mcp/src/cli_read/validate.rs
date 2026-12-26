use std::time::Duration;

use rmcp::model::Tool;
use rmcp::ErrorData;
use serde_json::{json, Value};

use super::{tool, Answer};
use crate::limits::CHILD_READ_SECS;
use crate::read::failed;
use crate::{arguments, Server};

pub(super) fn tools() -> Vec<Tool> {
    let finding = json!({
        "type": "object",
        "properties": {
            "path": { "type": ["string", "null"] },
            "field": { "type": "string" },
            "message": { "type": "string" },
        },
        "required": ["path", "field", "message"],
        "additionalProperties": false,
    });
    let report = json!({
        "ok": { "type": "boolean" },
        "errors": { "type": "array", "items": finding },
        "warnings": { "type": "array", "items": finding },
    });
    vec![
        tool(
            "driver_validate",
            "Checks driver definitions against the accounts, the models, the tools, the hooks and the skills they name, and answers the report busfactory --json driver validate prints: ok, errors and warnings. Findings are an answer, not a failure of the call. path is a file or directory of the project; without it every scope is checked.",
            json!({ "path": { "type": "string" } }),
            &[],
            report.clone(),
            &["ok", "errors", "warnings"],
        ),
        tool(
            "skill_validate",
            "Checks the skills, and the skills the drivers name, and answers the report busfactory --json skill validate prints: ok, errors and warnings.",
            json!({}),
            &[],
            report,
            &["ok", "errors", "warnings"],
        ),
    ]
}

pub(super) fn call(server: &Server, name: &str, args: &Value) -> Answer {
    if !matches!(name, "driver_validate" | "skill_validate") {
        return None;
    }
    Some((|| {
        let optional: &[&str] = if name == "driver_validate" {
            &["path"]
        } else {
            &[]
        };
        let map = arguments(name, args, &[], optional)?;
        let path = match map.get("path") {
            None => None,
            Some(Value::String(p)) => Some(p.as_str()),
            Some(_) => {
                return Err(ErrorData::invalid_params(
                    format!("{name}: path must be a string"),
                    None,
                ));
            }
        };
        if let Some(bad) = path.filter(|p| !crate::cmd::stays_in(&server.project, p)) {
            return Ok(failed(
                server,
                &format!(
                    "{bad}: a path has to be relative and inside the project, with no .. in it"
                ),
            ));
        }
        let mut argv: Vec<String> = if name == "driver_validate" {
            vec!["driver".into(), "validate".into()]
        } else {
            vec!["skill".into(), "validate".into()]
        };
        if let Some(path) = path {
            argv.extend(["--".into(), path.into()]);
        }
        let done = match server.child_json(&argv, Duration::from_secs(CHILD_READ_SECS)) {
            Ok(done) => done,
            Err(why) => return Ok(failed(server, &why)),
        };
        if !matches!(done.code, 0 | 12) {
            return Ok(failed(
                server,
                &format!(
                    "busfactory {} failed, exit {}: {}",
                    argv[..2].join(" "),
                    done.code,
                    done.stderr.trim()
                ),
            ));
        }
        match done.json() {
            Ok(report) => Ok(server.data_result("a validation report", report)),
            Err(why) => Ok(failed(server, &why)),
        }
    })())
}
