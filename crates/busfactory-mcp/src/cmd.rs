//! The command tools (#473, epic #475): the busfactory commands that change things, one tool each,
//! each behind its own `--allow` capability. The table below is the whole surface: a tool is listed
//! only when its capability is on, so a client given `--allow write` for workflows does not also
//! get to rewrite memory or install an extension.
//!
//! A call starts `busfactory --cwd <project> <command> ...` as a child, so there is no second
//! implementation of any command here. What every call has to pass, in this order: the arguments
//! the schema allows (`-32602` otherwise), nothing in them the redactor would change (a key on a
//! child's command line is readable by every local user), every path inside the project, the
//! write rate limit, and (when the client can be asked) the retype confirmation. The child never
//! gets `BUSFACTORY_I_KNOW`, a bundle install never gets `--allow gates`, and a task input goes on
//! its stdin. The audit line of every call carries `via: "mcp"`.

use std::io::{Read, Write};
use std::path::{Component, Path};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rmcp::model::{CallToolResult, Tool, ToolAnnotations};
use rmcp::ErrorData;
use serde_json::{json, Map, Value};

use busfactory_core::mcp_tools::{by_name, Confirmation};

use crate::limits::WRITES_PER_MINUTE;
use crate::{arguments, schema, Server, DRAFT_2020_12};

/// How one argument reaches the command line. Options come first in table order, then `--`, then
/// the positionals, so a value that starts with a dash is still only text.
#[derive(Clone, Copy)]
enum Kind {
    /// A positional string.
    Pos,
    /// A positional list of strings.
    PosList,
    /// A positional path inside the project.
    Path,
    /// `--flag value`.
    Opt(&'static str),
    /// `--flag value` where the value is a path inside the project.
    PathOpt(&'static str),
    /// `--flag` when true.
    Switch(&'static str),
    /// The text goes to the child's stdin and the command line gets `--flag -`.
    Stdin(&'static str),
}

/// One command: its tool, its capability, what follows `busfactory`, its arguments (name, kind,
/// required) and whether it changes anything.
pub(crate) struct Cmd {
    pub(crate) tool: &'static str,
    pub(crate) cap: &'static str,
    argv: &'static [&'static str],
    args: &'static [(&'static str, Kind, bool)],
    pub(crate) writes: bool,
    /// Whether it deletes, prunes or overwrites, or runs with a force or apply flag.
    destructive: bool,
    about: &'static str,
}

pub(crate) const CMDS: [Cmd; 17] = [
    Cmd { tool: "workflow_pack", cap: "workflow-pack", argv: &["workflow", "pack"], writes: true, destructive: true,
        args: &[("output", Kind::PathOpt("--output"), true), ("description", Kind::Opt("--description"), false), ("with_agents", Kind::Switch("--with-agents"), false), ("force", Kind::Switch("--force"), false), ("names", Kind::PosList, true)],
        about: "Put workflows into one .busfactory bundle file inside the project (busfactory workflow pack)." },
    Cmd { tool: "workflow_install", cap: "workflow-install", argv: &["workflow", "install"], writes: true, destructive: true,
        args: &[("user", Kind::Switch("--user"), false), ("force", Kind::Switch("--force"), false), ("file", Kind::Path, true)],
        about: "Unpack a .busfactory bundle into the project's workflows, or the user's. Gates are never trusted from here (busfactory workflow install)." },
    Cmd { tool: "workflow_diff", cap: "workflow-diff", argv: &["workflow", "diff"], writes: false, destructive: false,
        args: &[("a", Kind::Pos, true), ("b", Kind::Pos, true)],
        about: "Compare two workflows or saved plans (busfactory workflow diff)." },
    Cmd { tool: "workflow_manifest", cap: "workflow-manifest", argv: &["workflow", "manifest"], writes: true, destructive: false,
        args: &[("input", Kind::Stdin("--input"), false), ("rerun_of", Kind::Opt("--rerun-of"), false), ("target", Kind::Pos, true)],
        about: "Print the run-manifest.json a run of the workflow starts from; the task input is sent on stdin (busfactory workflow manifest)." },
    Cmd { tool: "workflow_export", cap: "workflow-export", argv: &["workflow", "export"], writes: true, destructive: true,
        args: &[("dir", Kind::PathOpt("--dir"), false), ("apply", Kind::Opt("--apply"), false), ("target", Kind::Pos, true)],
        about: "Preview, or with apply (the hash the preview printed) write, the workflow's subagents as agent files (busfactory workflow export)." },
    Cmd { tool: "agent_new", cap: "agent-new", argv: &["agent", "new"], writes: true, destructive: false,
        args: &[("name", Kind::Pos, true)],
        about: "Write a new agent definition (busfactory agent new)." },
    Cmd { tool: "agent_import", cap: "agent-import", argv: &["agent", "import"], writes: true, destructive: false,
        args: &[("dir", Kind::Path, true)],
        about: "Import agent files from a directory of the project (busfactory agent import)." },
    Cmd { tool: "config_init", cap: "config-init", argv: &["config", "init"], writes: true, destructive: false,
        args: &[],
        about: "Write a default config.toml (busfactory config init)." },
    Cmd { tool: "project_init", cap: "project-init", argv: &["init"], writes: true, destructive: false,
        args: &[],
        about: "Put the example workflows in .busfactory/workflows (busfactory init)." },
    Cmd { tool: "handoff_create", cap: "handoff-create", argv: &["handoff", "create"], writes: true, destructive: false,
        args: &[("outcome", Kind::Opt("--outcome"), false), ("goal", Kind::Opt("--goal"), false), ("now", Kind::Opt("--now"), false)],
        about: "Write a handoff from the topic's ledger (busfactory handoff create)." },
    Cmd { tool: "ledger_new", cap: "ledger-new", argv: &["ledger", "new"], writes: true, destructive: false,
        args: &[("topic", Kind::Pos, true)],
        about: "Start the ledger of a topic (busfactory ledger new)." },
    Cmd { tool: "ledger_update", cap: "ledger-update", argv: &["ledger", "update"], writes: true, destructive: true,
        args: &[("append", Kind::Switch("--append"), false), ("section", Kind::Pos, true), ("text", Kind::Pos, true)],
        about: "Replace or append to a section of the ledger (busfactory ledger update)." },
    Cmd { tool: "memory_add", cap: "memory-add", argv: &["memory", "add"], writes: true, destructive: false,
        args: &[("type", Kind::Opt("--type"), false), ("scope", Kind::Opt("--scope"), false), ("text", Kind::Pos, true)],
        about: "Add a memory (busfactory memory add)." },
    Cmd { tool: "memory_index", cap: "memory-index", argv: &["memory", "index"], writes: true, destructive: true,
        args: &[],
        about: "Rebuild the memory index (busfactory memory index)." },
    Cmd { tool: "skill_import", cap: "skill-import", argv: &["skill", "import"], writes: true, destructive: false,
        args: &[("dir", Kind::Path, true)],
        about: "Copy the SKILL.md files of a directory of the project into .busfactory/skills (busfactory skill import)." },
    Cmd { tool: "session_prune", cap: "session-prune", argv: &["session", "prune"], writes: true, destructive: true,
        args: &[("older_than", Kind::Opt("--older-than"), false)],
        about: "Delete recorded sessions older than an age (busfactory session prune)." },
    Cmd { tool: "extensions_test", cap: "extensions-test", argv: &["extensions", "test"], writes: true, destructive: false,
        args: &[("target", Kind::Pos, true)],
        about: "Run the recorded streams of a package directory or an installed id, offline (busfactory extensions test)." },
];

/// The longest a child may run.
const TIMEOUT: Duration = Duration::from_secs(120);

fn find(tool: &str) -> Option<&'static Cmd> {
    CMDS.iter().find(|c| c.tool == tool)
}

/// Whether `tool` is one of these, for the audit line and the confirmation.
pub(crate) fn is_tool(tool: &str) -> bool {
    find(tool).is_some()
}

/// Whether `tool` is one of these and changes something, so it asks first.
pub(crate) fn changes(tool: &str) -> bool {
    find(tool).is_some()
        && by_name(tool).is_some_and(|r| r.confirmation != Confirmation::None)
}

pub(crate) fn tools() -> impl Iterator<Item = Tool> {
    CMDS.iter().map(|c| {
        let strings = json!({ "type": "array", "items": { "type": "string" } });
        let props: Map<String, Value> = c
            .args
            .iter()
            .map(|(key, kind, _)| {
                let shape = match kind {
                    Kind::Switch(_) => json!({ "type": "boolean" }),
                    Kind::PosList => strings.clone(),
                    _ => json!({ "type": "string" }),
                };
                ((*key).to_owned(), shape)
            })
            .collect();
        let required: Vec<&str> = c.args.iter().filter(|a| a.2).map(|a| a.0).collect();
        Tool::new(
            c.tool,
            format!("{} Needs --allow {}.", c.about, c.cap),
            schema(json!({
                "$schema": DRAFT_2020_12,
                "type": "object",
                "properties": props,
                "required": required,
                "additionalProperties": false,
            })),
        )
        .with_raw_output_schema(schema(json!({
            "$schema": DRAFT_2020_12,
            "type": "object",
            "properties": {
                "command": { "type": "string" },
                "exit_code": { "type": "integer" },
                "stdout": { "type": "string" },
                "stderr": { "type": "string" },
            },
        })))
        .with_annotations(
            ToolAnnotations::new()
                .read_only(!c.writes)
                .destructive(c.destructive)
                .idempotent(false)
                .open_world(false),
        )
    })
}

/// A path that stays inside the project: relative, no `..`, no leading dash, not empty.
fn inside(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('-')
        && !path.contains('\0')
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

impl Server {
    /// One call of a command tool. The tool is on (`admit` checked) and `name` is in the table.
    pub(crate) fn command_tool(
        &self,
        name: &str,
        args: &Value,
        now: Instant,
    ) -> Result<CallToolResult, ErrorData> {
        let spec = find(name).expect("admit only lets listed tools through");
        let required: Vec<&str> = spec.args.iter().filter(|a| a.2).map(|a| a.0).collect();
        let optional: Vec<&str> = spec.args.iter().filter(|a| !a.2).map(|a| a.0).collect();
        let map = arguments(name, args, &required, &optional)?;
        let wrong = |key: &str, want: &str| {
            ErrorData::invalid_params(format!("{name}: {key} must be {want}"), None)
        };

        let (mut opts, mut pos): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
        let (mut texts, mut paths, mut stdin) =
            (Vec::<&str>::new(), Vec::<&str>::new(), None::<&str>);
        for &(key, kind, _) in spec.args {
            let Some(value) = map.get(key) else { continue };
            if let Kind::Switch(flag) = kind {
                if value.as_bool().ok_or_else(|| wrong(key, "true or false"))? {
                    opts.push(flag.to_owned());
                }
                continue;
            }
            if let Kind::PosList = kind {
                let items: Vec<&str> = value
                    .as_array()
                    .and_then(|a| a.iter().map(Value::as_str).collect())
                    .ok_or_else(|| wrong(key, "a list of strings"))?;
                texts.extend(&items);
                pos.extend(items.into_iter().map(str::to_owned));
                continue;
            }
            let text = value.as_str().ok_or_else(|| wrong(key, "a string"))?;
            texts.push(text);
            match kind {
                Kind::Pos => pos.push(text.to_owned()),
                Kind::Path => {
                    paths.push(text);
                    pos.push(text.to_owned());
                }
                Kind::PathOpt(flag) => {
                    paths.push(text);
                    opts.extend([flag.to_owned(), text.to_owned()]);
                }
                Kind::Opt(flag) => opts.extend([flag.to_owned(), text.to_owned()]),
                Kind::Stdin(flag) => {
                    stdin = Some(text);
                    opts.extend([flag.to_owned(), "-".to_owned()]);
                }
                _ => {}
            }
        }
        if texts.iter().any(|t| self.redactor.redact(t) != *t) {
            return Ok(self.fail("an argument looks like a credential, so nothing was started: a command line is readable by every local user"));
        }
        if let Some(bad) = paths.iter().find(|p| !inside(p)) {
            return Ok(self.fail(format!(
                "{}: a path has to be relative and inside the project, with no .. in it",
                self.redactor.redact(bad)
            )));
        }
        let Some(program) = &self.commands else {
            return Ok(
                self.fail("this server was started without a busfactory binary to run commands")
            );
        };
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

        let mut child = Command::new(program);
        child
            .arg("--cwd")
            .arg(&self.project)
            .args(spec.argv)
            .args(&opts);
        if !pos.is_empty() {
            child.arg("--").args(&pos);
        }
        child
            .env_remove("BUSFACTORY_I_KNOW")
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = match child.spawn() {
            Ok(c) => c,
            Err(e) => return Ok(self.fail(format!("could not start busfactory: {e}"))),
        };
        if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
            let text = text.to_owned();
            thread::spawn(move || {
                let _ = pipe.write_all(text.as_bytes());
            });
        }
        let drain = |mut stream: Box<dyn Read + Send>| {
            thread::spawn(move || {
                let mut kept = Vec::new();
                let _ = (&mut stream).take(1 << 20).read_to_end(&mut kept);
                let _ = std::io::copy(&mut stream, &mut std::io::sink());
                kept
            })
        };
        let out = drain(Box::new(child.stdout.take().expect("piped")));
        let err = drain(Box::new(child.stderr.take().expect("piped")));
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) if started.elapsed() < TIMEOUT => thread::sleep(Duration::from_millis(20)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
            }
        };
        let tail = |bytes: Vec<u8>| {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let mut from = text.len().saturating_sub(32 * 1024);
            while !text.is_char_boundary(from) {
                from += 1;
            }
            text[from..].to_owned()
        };
        let (stdout, stderr) = (
            tail(out.join().unwrap_or_default()),
            tail(err.join().unwrap_or_default()),
        );
        let command = spec.argv.join(" ");
        let Some(status) = status else {
            return Ok(self.fail(format!(
                "busfactory {command} did not finish in {} s and was stopped",
                TIMEOUT.as_secs()
            )));
        };
        let code = status.code().unwrap_or(-1);
        if code != 0 {
            return Ok(self.fail(format!(
                "busfactory {command} failed, exit {code}: {}",
                stderr.trim()
            )));
        }
        Ok(self.done(
            json!({ "command": command, "exit_code": code, "stdout": stdout, "stderr": stderr }),
        ))
    }
}
