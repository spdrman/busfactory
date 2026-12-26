use busfactory_trace::causal::reproducibility;
use busfactory_trace::compare::{compare_runs, result_mismatch, RunInput};
use busfactory_trace::eval::EvaluationResult;
use busfactory_trace::view::{self, Recorded};
use rmcp::model::Tool;
use rmcp::ErrorData;
use serde_json::{json, Value};

use super::{cut_text, tool, Answer};
use crate::limits::READ_ROWS_MAX;
use crate::read::failed;
use crate::{arguments, Server};

const NAMES: [&str; 4] = [
    "recorded_runs_replay",
    "recorded_runs_compare",
    "recorded_runs_repro",
    "recorded_runs_rerun",
];

pub(super) fn tools() -> Vec<Tool> {
    let run = json!({ "type": "string", "maxLength": 200 });
    vec![
        tool(
            "recorded_runs_replay",
            "One recorded run replayed offline: every state transition in order, then the graph, as text, or with events the recorded events as the JSON lines stored (busfactory runs replay).",
            json!({ "run": run, "events": { "type": "boolean" } }),
            &["run"],
            json!({ "run": { "type": "string" }, "text": { "type": "string" }, "events": { "type": "array", "items": { "type": "object" } }, "truncated": { "type": "boolean" } }),
            &["run", "truncated"],
        ),
        tool(
            "recorded_runs_compare",
            "Two recorded runs side by side: tests, latency, tokens and cost, tools, routing, outputs, git state and environment mismatches, as busfactory --json runs compare prints. result_a and result_b are the evaluation results themselves (objects), never file paths.",
            json!({ "a": run, "b": run, "result_a": { "type": "object" }, "result_b": { "type": "object" } }),
            &["a", "b"],
            json!({ "a": { "type": "object" }, "b": { "type": "object" }, "deltas": { "type": "array" }, "environment": { "type": "array" }, "comparable": {} }),
            &["a", "b", "deltas", "environment", "comparable"],
        ),
        tool(
            "recorded_runs_repro",
            "What a replay and what a rerun of one recorded run would need, and what its trace does not carry, as busfactory --json runs repro prints.",
            json!({ "run": run }),
            &["run"],
            json!({ "run": { "type": "string" }, "replay": {}, "rerun": {} }),
            &["run", "replay", "rerun"],
        ),
        tool(
            "recorded_runs_rerun",
            "Says what busfactory runs rerun says: a rerun is not available yet, and its outcome could differ from the recording. Starts nothing.",
            json!({ "run": run }),
            &["run"],
            json!({}),
            &[],
        ),
    ]
}

fn load(server: &Server, run: &str) -> Result<(String, Recorded), String> {
    let root = server.paths.state.join("traces");
    let dir = view::resolve(&root, run)?;
    let name = dir
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    Recorded::load(&dir)
        .map(|rec| (name.clone(), rec))
        .map_err(|e| format!("run {name}: {e}"))
}

pub(super) fn call(server: &Server, name: &str, args: &Value) -> Answer {
    if !NAMES.contains(&name) {
        return None;
    }
    Some((|| {
        let (required, optional): (&[&str], &[&str]) = match name {
            "recorded_runs_replay" => (&["run"], &["events"]),
            "recorded_runs_compare" => (&["a", "b"], &["result_a", "result_b"]),
            _ => (&["run"], &[]),
        };
        let map = arguments(name, args, required, optional)?;
        for key in required {
            if !map[*key].is_string() {
                return Err(ErrorData::invalid_params(
                    format!("{name}: {key} must be a string"),
                    None,
                ));
            }
        }
        if map.get("events").is_some_and(|v| !v.is_boolean()) {
            return Err(ErrorData::invalid_params(
                format!("{name}: events must be true or false"),
                None,
            ));
        }
        let given = |key: &str| map[key].as_str().unwrap_or_default().to_owned();
        match name {
            "recorded_runs_compare" => {
                for key in ["result_a", "result_b"] {
                    if map.get(key).is_some_and(|v| !v.is_object()) {
                        return Err(ErrorData::invalid_params(
                            format!("{name}: {key} must be an object"),
                            None,
                        ));
                    }
                }
                let parse = |key: &str| {
                    map.get(key)
                        .map(|v| {
                            serde_json::from_value::<EvaluationResult>(v.clone())
                                .map_err(|e| format!("evaluation result {key}: {e}"))
                        })
                        .transpose()
                };
                let (res_a, res_b) = match (parse("result_a"), parse("result_b")) {
                    (Ok(a), Ok(b)) => (a, b),
                    (Err(why), _) | (_, Err(why)) => return Ok(failed(server, &why)),
                };
                let (name_a, rec_a) = match load(server, &given("a")) {
                    Ok(loaded) => loaded,
                    Err(why) => return Ok(failed(server, &why)),
                };
                let (name_b, rec_b) = match load(server, &given("b")) {
                    Ok(loaded) => loaded,
                    Err(why) => return Ok(failed(server, &why)),
                };
                for (id, rec, res) in [(&name_a, &rec_a, &res_a), (&name_b, &rec_b, &res_b)] {
                    if let Some(why) = res.as_ref().and_then(|r| result_mismatch(rec, r)) {
                        return Ok(failed(
                            server,
                            &format!("evaluation result for run {}: {why}", view::clean(id, 160)),
                        ));
                    }
                }
                let comparison = compare_runs(
                    &RunInput {
                        id: &name_a,
                        rec: &rec_a,
                        result: res_a.as_ref(),
                    },
                    &RunInput {
                        id: &name_b,
                        rec: &rec_b,
                        result: res_b.as_ref(),
                    },
                );
                Ok(server.data_result(
                    "two recorded runs compared",
                    serde_json::to_value(&comparison).unwrap_or_default(),
                ))
            }
            _ => {
                let (id, rec) = match load(server, &given("run")) {
                    Ok(loaded) => loaded,
                    Err(why) => return Ok(failed(server, &why)),
                };
                match name {
                    "recorded_runs_repro" => Ok(server.data_result(
                        "what a recorded run needs to be reproduced",
                        serde_json::to_value(reproducibility(&id, &rec)).unwrap_or_default(),
                    )),
                    "recorded_runs_rerun" => Ok(failed(
                        server,
                        &format!(
                            "runs rerun is not available yet: a rerun starts a new attempt of the CLI, which needs the scheduler (#288, #289). \
                             Its outcome may differ from run {id}: a model does not repeat itself. \
                             recorded_runs_replay shows the recorded run offline"
                        ),
                    )),
                    _ if map.get("events") == Some(&json!(true)) => {
                        let events: Vec<Value> = rec
                            .raw
                            .iter()
                            .filter_map(|raw| serde_json::from_slice(raw).ok())
                            .take(READ_ROWS_MAX)
                            .collect();
                        let truncated = rec.raw.len() > READ_ROWS_MAX;
                        Ok(server.data_result(
                            "the recorded events of a run",
                            json!({ "run": id, "events": events, "truncated": truncated }),
                        ))
                    }
                    _ => {
                        let text = view::replay(&rec, &id);
                        let (shown, truncated) = cut_text(&text);
                        Ok(server.data_result(
                            "a recorded run replayed",
                            json!({ "run": id, "text": shown, "truncated": truncated }),
                        ))
                    }
                }
            }
        }
    })())
}
