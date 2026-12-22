//! The screen commands a client may send (#471). A line that would open a screen or menu for the
//! user's keys is answered from the session's own state instead, as structured content, and
//! nothing opens: the user's next key is never answering a client's menu.

use busfactory_core::state::value::as_list;
use busfactory_core::state::{ACCOUNTS, AGENTS_DEFS, WORKFLOWS};
use busfactory_core::{App, Command, Msg, Screen, WorkflowFile};
use busfactory_graph::{Graph, Value};
use serde_json::{json, Value as Json};

use crate::commands;
use crate::input::Context;
use crate::prompt::Sent;

/// A graph value as JSON the way a client reads it (a map is an object, not a tagged variant).
/// A handle or bytes is left out: the answers only hold short fields.
fn json_of(v: &Value) -> Json {
    match v {
        Value::Bool(b) => json!(b),
        Value::I64(n) => json!(n),
        Value::F64(n) => json!(n),
        Value::Str(t) => json!(t.as_str()),
        Value::List(l) => Json::Array(l.iter().map(json_of).collect()),
        Value::Map(m) => Json::Object(m.iter().map(|(k, v)| (k.to_string(), json_of(v))).collect()),
        Value::Null | Value::Bytes(_) | Value::Handle(_) => Json::Null,
    }
}

/// The rows under `key`, each cut down to the fields in `keep`. A key reference or a path never
/// is among them, so the answer carries none.
fn rows<G: Graph>(app: &App<G>, key: &str, keep: &[&str]) -> Vec<Json> {
    app.graph
        .read_key(key)
        .map_or(&[][..], as_list)
        .iter()
        .map(|row| {
            let all = json_of(row);
            let kept = keep
                .iter()
                .filter_map(|k| Some((k.to_string(), all.get(*k)?.clone())));
            Json::Object(kept.collect())
        })
        .collect()
}

/// What `line` answers when it is a screen command, read from the graph; `None` for any other
/// line, which goes the way it always went. `Err` is the sentence for the client.
pub fn answer<G: Graph>(app: &App<G>, cx: &Context, line: &str) -> Option<Result<Json, String>> {
    let Sent::Msgs(msgs) = commands::send(line, &cx.env(&cx.workflows)) else {
        return None;
    };
    let [Msg::Command(command)] = &msgs[..] else {
        return None;
    };
    let out = match command {
        Command::WorkflowFile(WorkflowFile::List) => {
            json!({"workflows": rows(app, WORKFLOWS, &["name", "scope", "description", "agents", "error", "runner", "bundle"])})
        }
        Command::WorkflowFile(WorkflowFile::Show(name)) => {
            let found = rows(
                app,
                WORKFLOWS,
                &[
                    "name",
                    "scope",
                    "description",
                    "agents",
                    "error",
                    "runner",
                    "bundle",
                ],
            )
            .into_iter()
            .find(|w| w["name"] == name.as_str());
            match found {
                Some(w) => json!({"workflow": w, "text_from": "workflow_get"}),
                None => return Some(Err(format!("no workflow named {name} (/workflow list)"))),
            }
        }
        Command::OpenScreen(Screen::Agents) => {
            let keep = [
                "name",
                "description",
                "role",
                "account",
                "background",
                "isolation",
                "max_turns",
                "scope",
                "model",
                "tools",
            ];
            json!({"agents": rows(app, AGENTS_DEFS, &keep)})
        }
        Command::OpenScreen(Screen::Accounts) => {
            json!({"accounts": rows(app, ACCOUNTS, &["name", "provider", "label", "default_model"])})
        }
        Command::OpenScreen(Screen::Models(_)) => {
            json!({"accounts": rows(app, ACCOUNTS, &["name", "provider", "default_model", "models"])})
        }
        Command::OpenTranscript(run) => {
            return Some(crate::remote::transcript(
                app,
                Some(&run.to_string()),
                None,
                None,
            ))
        }
        _ => return None,
    };
    Some(Ok(out))
}
