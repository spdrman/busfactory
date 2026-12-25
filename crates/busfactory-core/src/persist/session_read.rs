use std::fs;
use std::io;
use std::path::Path;

use busfactory_graph::mini::MiniGraph;
use serde_json::{json, Value};

use super::commits;
use super::frames::read_lines;
use super::session::{load, read_runs, MSGS};
use crate::app::App;
use crate::error::BusfactoryError;
use crate::redact::Redactor;
use crate::replay::replay_hash;

pub fn commit_rows(dir: &Path) -> io::Result<Vec<Value>> {
    Ok(commits::read_all(dir)?
        .into_iter()
        .map(|rec| json!({"time": rec.time, "intent": rec.intent, "changed": rec.changed.len(), "at": rec.at}))
        .collect())
}

pub fn messages_hash(dir: &Path) -> Result<String, BusfactoryError> {
    let recorded: String = read_lines(&dir.join(MSGS))?
        .iter()
        .map(|l| format!("{l}\n"))
        .collect();
    replay_hash(&recorded).map_err(BusfactoryError::Usage)
}

pub fn resumed(dir: &Path, id: &str) -> Result<Value, BusfactoryError> {
    let (snap, tail) = load(dir)?;
    let mut app = App::new(MiniGraph::new(), || 0);
    let at = snap.now;
    app.hydrate(snap, &tail)?;
    let runs = read_runs(dir).len();
    Ok(json!({"session": id, "runs": runs, "snapshot_time": at, "replayed": tail.len()}))
}

pub fn run_transcript(dir: &Path, run: &str, redactor: &Redactor) -> io::Result<Vec<Value>> {
    let path = dir.join("runs").join(run).join("transcript.jsonl");
    Ok(fs::read_to_string(path)?
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .map(|mut v| {
            redactor.redact_json(&mut v);
            v
        })
        .collect())
}

pub fn markdown(run: &str, driver: &str, lines: &[Value]) -> String {
    let mut md = format!("# Run {run} ({driver})\n");
    for l in lines {
        let when = l["t"].as_str().unwrap_or("");
        match l["type"].as_str().unwrap_or("") {
            "message" => {
                let via = match (l["via"].as_str(), l["client"].as_str()) {
                    (Some(via), Some(client)) => format!(", via {via} ({client})"),
                    (Some(via), None) => format!(", via {via}"),
                    _ => String::new(),
                };
                md.push_str(&format!(
                    "\n## {}{via} ({when})\n",
                    l["role"].as_str().unwrap_or("?")
                ));
                for b in l["blocks"].as_array().into_iter().flatten() {
                    match b["type"].as_str().unwrap_or("") {
                        "tool_use" => md.push_str(&format!(
                            "\nTool call `{}`:\n\n```json\n{}\n```\n",
                            b["name"].as_str().unwrap_or("?"),
                            b["input"]
                        )),
                        "thinking" => {
                            md.push_str(&format!("\n> {}\n", b["text"].as_str().unwrap_or("")))
                        }
                        _ => md.push_str(&format!("\n{}\n", b["text"].as_str().unwrap_or(""))),
                    }
                }
            }
            "tool_result" => {
                let err = if l["is_error"] == true {
                    " (error)"
                } else {
                    ""
                };
                md.push_str(&format!(
                    "\n### Result{err}, {} bytes\n\n```text\n{}\n```\n",
                    l["bytes"],
                    l["content"].as_str().unwrap_or("")
                ));
                if l["truncated"] == true {
                    md.push_str(&format!(
                        "\nCut; the whole text is in `{}`.\n",
                        l["full"].as_str().unwrap_or("")
                    ));
                }
            }
            "compact_boundary" => md.push_str(&format!(
                "\n---\nCompacted at {} tokens.\n",
                l["pre_tokens"]
            )),
            "end" => md.push_str(&format!(
                "\n---\nEnded {} after {} turns.\n",
                l["status"].as_str().unwrap_or("?"),
                l["turns"]
            )),
            _ => {}
        }
    }
    md
}
