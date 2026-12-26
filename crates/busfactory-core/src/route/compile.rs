//! The route compiler (#283, spec sections 4.1 and 4.2): a parsed route and the driver
//! definitions it names become one normalized plan. The plan is the definition DAG with typed
//! connections, the fan-out groups, the envelope, the approval boundary, a content hash for every prompt
//! and driver, the invocation each stop would get and the routing decisions, all with a
//! `plan_hash` over the lot. Nothing runs, and nothing in the plan depends on the host, the clock
//! or the order a map happens to iterate in, so the same input gives the same bytes anywhere.

use std::collections::BTreeMap;
use std::path::Path;

use indexmap::IndexMap;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use super::graph::{self, Dag};
use super::jev::{self, Request};
use super::{driver_handoff, reads, Capability, Mode, Problem, Route, Runtime};
use crate::driver::def::{model_str, to_json};
use crate::driver::{DriverDef, Isolation, PermissionMode, Scope, ToolPattern};
use crate::ids::DriverName;
use crate::persist::fs::version_refusal;
use crate::tools::effective_tools;
use crate::Redactor;

pub const PLAN_VERSION: u32 = 2;

pub fn plan_refusal(plan: &Value, path: &Path) -> Option<String> {
    let compiler = plan["compiler"]
        .as_str()
        .and_then(|c| c.rsplit('/').next())
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or(0);
    let version = plan["manifest_version"].as_u64().unwrap_or(0);
    let current = u64::from(PLAN_VERSION);
    let found = if version.min(compiler) < current {
        version.min(compiler)
    } else {
        version.max(compiler)
    };
    version_refusal(path, found, current)
}

/// `sha256:<hex>` of `text` with CRLF line ends read as LF, so a checkout that converts line ends
/// does not change a version.
pub fn content_hash(text: &str) -> String {
    let digest = Sha256::digest(text.replace("\r\n", "\n").as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256:{hex}")
}

/// `v` as JSON with every object's keys sorted and no whitespace: what `plan_hash` hashes.
pub fn canonical_json(v: &Value) -> String {
    fn write(v: &Value, out: &mut String) {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                out.push('{');
                for (i, k) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::String(k.clone()).to_string());
                    out.push(':');
                    write(&m[k], out);
                }
                out.push('}');
            }
            Value::Array(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(x, out);
                }
                out.push(']');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut out = String::new();
    write(v, &mut out);
    out
}

/// The hash of a compiled plan: `content_hash` of its canonical JSON without the `plan_hash`
/// key. A saved plan whose stored hash differs from this was edited by hand.
pub fn plan_hash(plan: &Value) -> String {
    let mut body = plan.clone();
    if let Some(m) = body.as_object_mut() {
        m.remove("plan_hash");
        // The numbers of #500 are read off the plan, so they are not part of it.
        m.remove("distribution");
        // How many sessions are attached right now is a fact about the machine, not the plan (#479).
        if let Some(a) = m
            .get_mut("attached_sessions")
            .and_then(Value::as_object_mut)
        {
            a.remove("available");
        }
    }
    content_hash(&canonical_json(&body))
}

/// The driver tools that grant a capability.
fn granted_by(c: Capability) -> &'static [&'static str] {
    match c {
        Capability::RepoRead => &["read", "glob", "grep", "ls"],
        Capability::RepoWrite => &["write", "edit"],
        Capability::Shell | Capability::NetworkWrite | Capability::GitMerge => &["bash"],
        Capability::Network => &["web_fetch"],
        Capability::AssignDriver => &["assign_driver"],
        Capability::DestructiveTool => &["bash", "write", "edit"],
    }
}

const ALL: [Capability; 8] = [
    Capability::RepoRead,
    Capability::RepoWrite,
    Capability::Shell,
    Capability::Network,
    Capability::AssignDriver,
    Capability::NetworkWrite,
    Capability::GitMerge,
    Capability::DestructiveTool,
];

/// The tool names a stop's driver gets when the lead starts it (depth 1, foreground).
fn tool_names(def: &DriverDef) -> Vec<String> {
    let depth = crate::orchestrator::Limits::default().max_spawn_depth;
    crate::tools::effective_tools(def, def.role, 1, false, depth)
        .allow
        .iter()
        .map(|p| p.tool.to_string())
        .collect()
}

/// The capabilities `tools` grant.
fn grants(tools: &[String]) -> Vec<Capability> {
    ALL.into_iter()
        .filter(|c| granted_by(*c).iter().any(|t| tools.iter().any(|x| x == t)))
        .collect()
}

/// The capabilities a stop `requires` that its driver's tools don't grant, with the tools added to
/// the running session counted as granting too.
pub fn capability_problems(
    wf: &Route,
    drivers: &IndexMap<DriverName, DriverDef>,
    live: &crate::live_tools::LiveTools,
) -> Vec<Problem> {
    let mut out = Vec::new();
    for (i, s) in wf.stops.iter().enumerate() {
        let Some(def) = drivers.get(&s.driver) else {
            continue;
        };
        let mut tools = tool_names(def);
        tools.extend(
            live.allow_for(s.driver.as_str())
                .iter()
                .map(|p| p.tool.to_string()),
        );
        let named = live.grants_for(s.driver.as_str());
        for c in &s.requires {
            let by = granted_by(*c);
            if !named.contains(c) && !by.iter().any(|t| tools.iter().any(|x| x == t)) {
                out.push(Problem {
                    stop: Some(i + 1),
                    field: Some("requires".into()),
                    message: format!(
                        "requires {}, and driver {} has no tool that grants it ({})",
                        c.as_str(),
                        s.driver,
                        by.join(" or ")
                    ),
                });
            }
        }
    }
    out
}

/// A busfactory tool's name in Claude Code, for the ones that have one.
fn claude_tool(tool: &str) -> Option<&'static str> {
    Some(match tool {
        "read" => "Read",
        "write" => "Write",
        "edit" => "Edit",
        "glob" => "Glob",
        "grep" => "Grep",
        "bash" => "Bash",
        "web_fetch" => "WebFetch",
        "assign_driver" => "Agent",
        _ => return None,
    })
}

/// The Claude Code tools of a driver, sorted. `Agent` only for a stop that launches native
/// subagents.
fn claude_tools(def: &DriverDef, delegates: bool) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = tool_names(def)
        .iter()
        .filter_map(|t| claude_tool(t))
        .filter(|t| delegates || *t != "Agent")
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// A model alias Claude Code takes on `--model`, when the driver asks for one.
fn claude_model(def: &DriverDef) -> Option<&str> {
    let m = model_str(&def.model);
    ["haiku", "sonnet", "opus"].contains(&m).then_some(m)
}

fn live_invocation(
    wf: &Route,
    drivers: &IndexMap<DriverName, DriverDef>,
    i: usize,
) -> Result<Value, String> {
    use crate::live::PermissionMode as Live;
    let stop = &wf.stops[i];
    let def = &drivers[&stop.driver];
    let config = wf.live.clone().unwrap_or_default();
    let effective = effective_tools(def, def.role, 1, false, u8::MAX);
    let refused = |p: &ToolPattern| {
        format!(
            "driver {} has the tool rule `{p}`, which a live CLI cannot hold: use a driver without it, or leave live out",
            stop.driver
        )
    };
    let bounded = effective
        .allow
        .iter()
        .find(|p| p.spec.is_some() && claude_tool(&p.tool).is_some());
    if let Some(p) = bounded {
        return Err(refused(p));
    }
    let mut denied = Vec::new();
    for p in &effective.deny {
        match (claude_tool(&p.tool), &p.spec) {
            (Some("Bash"), Some(spec)) => denied.push(format!("Bash({spec})")),
            (Some(_), _) => return Err(refused(p)),
            (None, _) => {}
        }
    }
    let claudes = |m: &str| {
        let base = m.strip_suffix("[1m]").unwrap_or(m);
        ["haiku", "sonnet", "opus"].contains(&base) || base.starts_with("claude-")
    };
    let mut not_held: Vec<String> = Vec::new();
    let (model, model_from) = match (&stop.model, model_str(&def.model)) {
        (Some(m), _) if claudes(m) => (Some(m.clone()), "the stop"),
        (Some(m), _) => {
            return Err(format!(
                "model `{m}` is not one the claude program takes: want haiku, sonnet, opus or a claude- name"
            ))
        }
        (None, m) if claudes(m) => (Some(m.to_owned()), "the driver"),
        (None, m) => {
            if m != "inherit" {
                not_held.push(format!("model {m}"));
            }
            (None, "the CLI's own setting")
        }
    };
    let mode = match (def.permission_mode, config.permission_mode) {
        (PermissionMode::Plan, _) | (_, Live::Plan) => Live::Plan,
        (PermissionMode::DontAsk, _) | (_, Live::DontAsk) => Live::DontAsk,
        (_, route) => route,
    };
    if wf
        .stops
        .iter()
        .enumerate()
        .any(|(n, s)| s.parent.as_deref() == Some(wf.key(i)) && wf.native(n))
    {
        return Err(
            "a live CLI starts no native stops: give them a CLI of their own, or leave live out"
                .into(),
        );
    }
    for (name, asked) in [
        ("max_turns", def.max_turns.is_some()),
        ("max_tokens_total", def.max_tokens_total.is_some()),
        ("hooks", to_json(def).get("hooks").is_some()),
        ("skills", !def.skills.is_empty()),
        ("effort", def.effort.is_some()),
        ("memory", def.memory.is_some()),
        ("omit_project_rules", def.omit_project_rules),
        ("isolation", def.isolation != Isolation::None),
    ] {
        if asked {
            not_held.push(name.to_owned());
        }
    }
    Ok(json!({
        "kind": "live_cli",
        "driver": stop.driver.as_str(),
        "child": "an interactive claude in a pty, one CLI per attempt",
        "prompt_via": "bracketed paste, never an argument",
        "permission_mode": mode,
        "mcp_tools": config.mcp,
        "tools": claude_tools(def, false),
        "denied_tools": denied,
        "model": model,
        "model_from": model_from,
        "instructions": def.system_prompt.replace("\r\n", "\n"),
        "max_cost_usd": def.max_cost_usd,
        "not_held": not_held,
    }))
}

/// The native subagents stop `parent` launches, as Claude Code's `--agents` JSON takes them: the
/// definition's prompt first (stable across routes, so cache friendly) and the stop's after it.
pub fn native_drivers(
    wf: &Route,
    drivers: &IndexMap<DriverName, DriverDef>,
    parent: usize,
) -> BTreeMap<String, Value> {
    let mut out = BTreeMap::new();
    for (i, s) in wf.stops.iter().enumerate() {
        if s.parent.as_deref() != Some(wf.key(parent)) || !wf.native(i) {
            continue;
        }
        let Some(def) = drivers.get(&s.driver) else {
            continue;
        };
        let mut driver = json!({
            "description": def.description,
            "prompt": format!("{}\n\n{}", def.system_prompt.trim_end(), s.prompt.trim_end()),
            "tools": claude_tools(def, false),
        });
        if let Some(m) = s.model.as_deref().or_else(|| claude_model(def)) {
            driver["model"] = json!(m);
        }
        out.insert(wf.key(i).to_owned(), driver);
    }
    out
}

/// Compiles `wf` (read from `source`) against `drivers`. `Err` is every problem found, and a
/// route with any is never planned.
pub fn compile(
    wf: &Route,
    source: &str,
    drivers: &IndexMap<DriverName, DriverDef>,
    redactor: &Redactor,
) -> Result<Value, Vec<Problem>> {
    let refuse = |message: String| Problem {
        stop: None,
        field: None,
        message,
    };
    if wf.stops.len() > graph::MAX_STOPS {
        return Err(vec![refuse(format!(
            "{} stops: the compiler plans at most {} stops",
            wf.stops.len(),
            graph::MAX_STOPS
        ))]);
    }
    let mut problems = Vec::new();
    if redactor.redact(source) != source {
        problems.push(refuse(
            "the route contains something that looks like a credential, so it gets no plan".into(),
        ));
    }
    // A native subagent's definition is copied into the plan as it is, so it is held to the same rule.
    for (i, s) in wf.stops.iter().enumerate() {
        if let Some(def) = drivers.get(&s.driver).filter(|_| wf.native(i) || s.live) {
            for (what, text) in [
                ("prompt", &def.system_prompt),
                ("description", &def.description),
            ] {
                if redactor.redact(text) != *text {
                    problems.push(Problem {
                        stop: Some(i + 1),
                        field: Some("driver".into()),
                        message: format!(
                            "the {what} of driver `{}` looks like a credential, so it gets no plan",
                            s.driver
                        ),
                    });
                }
            }
        }
    }
    for (i, s) in wf.stops.iter().enumerate() {
        if !drivers.contains_key(&s.driver) {
            problems.push(Problem {
                stop: Some(i + 1),
                field: Some("driver".into()),
                message: format!("no driver named `{}` in the roster", s.driver),
            });
        }
    }
    problems.extend(capability_problems(
        wf,
        drivers,
        &crate::live_tools::LiveTools::default(),
    ));
    for (i, s) in wf.stops.iter().enumerate() {
        if s.live && drivers.contains_key(&s.driver) {
            if let Err(message) = live_invocation(wf, drivers, i) {
                problems.push(Problem {
                    stop: Some(i + 1),
                    field: Some("live".into()),
                    message,
                });
            }
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }

    /// The process a `cli.claude` stop would start: the official executable with an argv vector and
    /// no shell, null stdin, a bounded environment, `--permission-prompts none` so anything that
    /// would ask is denied, only read-only tools approved in advance, and its native subagents inline
    /// in `--agents`, which writes no file. The prompt is rendered at run time from the versioned
    /// template, so the plan names it by hash.
    fn claude_invocation(
        wf: &Route,
        drivers: &IndexMap<DriverName, DriverDef>,
        i: usize,
        prompt_sha: &str,
    ) -> Value {
        let key = wf.key(i);
        let def = &drivers[&wf.stops[i].driver];
        let children = native_drivers(wf, drivers, i);
        let tools = claude_tools(def, !children.is_empty());
        let mut argv: Vec<String> = vec![
            "-p".into(),
            format!("<prompt of stop {key}, template {prompt_sha}, rendered at run time>"),
        ];
        for a in [
            "--output-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence",
            "--setting-sources",
            "project",
            "--strict-mcp-config",
            "--permission-prompts",
            "none",
        ] {
            argv.push(a.into());
        }
        if let Some(m) = wf.stops[i].model.as_deref().or_else(|| claude_model(def)) {
            argv.extend(["--model".into(), m.into()]);
        }
        let read_only = ["Agent", "Glob", "Grep", "Read"];
        let approved: Vec<&str> = tools
            .iter()
            .copied()
            .filter(|t| read_only.contains(t))
            .collect();
        let denied: Vec<&str> = tools
            .iter()
            .copied()
            .filter(|t| !read_only.contains(t))
            .collect();
        if !tools.is_empty() {
            argv.extend(["--tools".into(), tools.join(",")]);
        }
        if !approved.is_empty() {
            argv.extend(["--allowedTools".into(), approved.join(",")]);
        }
        let mut out = json!({
            "kind": "process",
            "program": "claude",
            "shell": false,
            "stdin": "null",
            "env_allowlist": ["CLAUDE_CONFIG_DIR", "HOME", "LANG", "PATH", "USER"],
            "writes_files": [],
            "denied_until_approved": denied,
        });
        if !children.is_empty() {
            let inline = Value::Object(children.clone().into_iter().collect::<Map<_, _>>());
            argv.extend([
                "--agents".into(),
                format!("<drivers json {}>", content_hash(&canonical_json(&inline))),
            ]);
            out["drivers"] = inline;
            out["delegation"] =
                json!({ "foreground": "requested_in_prompt", "host_enforced": false });
        }
        out["argv"] = json!(argv);
        out
    }

    let n = wf.stops.len();
    let native: Vec<bool> = (0..n).map(|i| wf.native(i)).collect();
    let def = |i: usize| &drivers[&wf.stops[i].driver];
    let granted: Vec<Vec<Capability>> = (0..n).map(|i| grants(&tool_names(def(i)))).collect();

    let mut prompts: BTreeMap<String, String> = BTreeMap::new();
    let mut driver_pins: BTreeMap<String, Value> = BTreeMap::new();
    let mut runtimes: BTreeMap<String, Value> = BTreeMap::new();
    let mut approvals: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut decisions = Vec::new();
    let mut notes = Vec::new();
    let mut stops = Vec::new();

    for (i, s) in wf.stops.iter().enumerate() {
        let key = wf.key(i);
        let d = def(i);
        let mut def_json = to_json(d);
        def_json["prompt"] = json!(d.system_prompt.replace("\r\n", "\n"));
        let driver_sha = content_hash(&canonical_json(&def_json));
        driver_pins.insert(
            s.driver.to_string(),
            json!({
                "sha256": driver_sha,
                "scope": match d.source.scope {
                    Scope::Cli => "cli",
                    Scope::Project => "project",
                    Scope::User => "user",
                    Scope::Extra(_) => "extra",
                    Scope::Builtin => "builtin",
                },
                "role": d.role.as_str(),
                "model": model_str(&d.model),
                "permission_mode": def_json["permission_mode"],
                "tools": tool_names(d),
            }),
        );
        let info = jev::runtime_info(s.runtime);
        runtimes.insert(
            info.id.to_owned(),
            json!({ "status": info.status, "capabilities": info.capabilities }),
        );
        let prompt_sha = content_hash(&s.prompt);
        prompts.insert(prompt_sha.clone(), s.prompt.replace("\r\n", "\n"));
        // The part of the prompt that is the same on every journey: everything before its first template.
        let prefix = s.prompt.find("{{").unwrap_or(s.prompt.len());
        if prefix == 0 {
            notes.push(format!(
                "stop {key}: the prompt starts with a template, so it has no stable prefix for the prompt cache; put the task text at the end"
            ));
        }

        if s.runtime == Runtime::Attached {
            notes.push(format!(
                "stop {key}: runs in the attached session under its own permissions, which stay with the user there; the driver's tools do not bound it"
            ));
        }

        // The approval boundary: what this stop's driver can do (and a gate, which runs a shell
        // command) that the route holds for a person's yes.
        let mut can = granted[i].clone();
        if s.gate.is_some() && !can.contains(&Capability::Shell) {
            can.push(Capability::Shell);
        }
        let held: Vec<&str> = ALL
            .into_iter()
            .filter(|c| can.contains(c) && wf.approvals.contains(c))
            .map(Capability::as_str)
            .collect();
        if !held.is_empty() {
            approvals.insert(key.to_owned(), held);
        }

        let parent = s.parent.as_deref().and_then(|p| wf.index(p));
        // The attached session works under its own permissions, so what the driver definition
        // grants says nothing about what the stop can do.
        let risk = if s.runtime == Runtime::Attached
            || granted[i].iter().any(|c| {
                matches!(
                    c,
                    Capability::Shell
                        | Capability::Network
                        | Capability::NetworkWrite
                        | Capability::GitMerge
                )
            }) {
            "side_effects"
        } else if granted[i].contains(&Capability::RepoWrite) {
            "writes"
        } else {
            "read_only"
        };
        let request = Request {
            task_id: key.to_owned(),
            requires: vec!["headless".into(), "one_shot".into()],
            candidates: vec![s.runtime.as_str().to_owned()],
            policy_revision: jev::policy_revision(),
            budget_class: if wf.limits.is_some() {
                "bounded"
            } else {
                "unbounded"
            }
            .into(),
            risk_class: risk.into(),
            requested_mode: s.mode,
            parent_runtime: parent.map(|p| wf.stops[p].runtime.as_str().to_owned()),
            approved: Vec::new(),
            account_provider: None,
        };
        let decision = jev::decide(&request);
        decisions.push(json!({ "stop": key, "request": request, "decision": decision }));

        let invocation = if native[i] {
            json!({
                "kind": "native_subagent",
                "launched_by": parent.map(|p| wf.key(p)),
                "via": "--agents",
            })
        } else {
            match s.runtime {
                Runtime::Busfactory => json!({
                    "kind": "busfactory_shift",
                    "driver": s.driver.as_str(),
                    "foreground": true,
                    "parent": parent.map(|p| wf.key(p)),
                    "isolation": s.isolation,
                }),
                Runtime::ClaudeCli if s.live => {
                    let mut live = live_invocation(wf, drivers, i).unwrap_or_default();
                    live["parent"] = json!(parent.map(|p| wf.key(p)));
                    live
                }
                Runtime::ClaudeCli => claude_invocation(wf, drivers, i, &prompt_sha),
                Runtime::CodexCli | Runtime::GeminiCli => json!({
                    "kind": "cli_shift",
                    "extension": if s.runtime == Runtime::CodexCli {
                        "org.devshell.busfactory.codex-cli"
                    } else {
                        "org.devshell.busfactory.gemini-cli"
                    },
                    "driver": s.driver.as_str(),
                    "prompt_via": "stdin",
                    "parent": parent.map(|p| wf.key(p)),
                }),
                Runtime::OpenRouter => json!({
                    "kind": "openrouter_shift",
                    "driver": s.driver.as_str(),
                    "billing": "separate_openrouter_credits",
                    "credential": "the openrouter account's own key only",
                    "needs": "the user's approval for this journey",
                    "parent": parent.map(|p| wf.key(p)),
                }),
                Runtime::Attached => json!({
                    "kind": "attached_session",
                    "driver": s.driver.as_str(),
                    "via": "next_stop and stop_result",
                    "needs": "--control-attach and an accepted /attach",
                }),
            }
        };
        let mut stop = json!({
            "key": key,
            "n": i + 1,
            "driver": s.driver.as_str(),
            "driver_sha256": driver_sha,
            "runtime": s.runtime.as_str(),
            "mode": if native[i] { Mode::Native } else { Mode::BusfactoryManaged },
            "mode_requested": s.mode,
            "parent": parent.map(|p| wf.key(p)),
            "requires": s.requires.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
            "isolation": s.isolation,
            "output": s.output,
            "gate": s.gate,
            "retries": s.retries,
            "prompt": {
                "sha256": prompt_sha,
                "reads": reads(&s.prompt),
                "stable_prefix_bytes": prefix,
                "volatile_at_end": s.prompt.rfind("}}").is_none_or(|end| s.prompt[end + 2..].trim().is_empty()),
            },
            "invocation": invocation,
        });
        // Only when set, so a plan of a file without one is what it always was.
        if let Some(m) = &s.model {
            stop["model"] = json!(m);
        }
        if let Some(a) = &s.attach_to {
            stop["attach_to"] = json!(a);
        }
        if s.live {
            stop["live"] = json!(true);
        }
        stops.push(stop);
    }

    let mut connections = Vec::new();
    let mut fan_out = Vec::new();
    if wf.connections.is_empty() {
        let scheduled: Vec<usize> = (0..n).filter(|&i| !native[i]).collect();
        for pair in scheduled.windows(2) {
            connections.push(
                json!({ "kind": "sequence", "from": wf.key(pair[0]), "to": wf.key(pair[1]) }),
            );
        }
        for (k, &i) in scheduled.iter().enumerate() {
            let retries = wf.stops[i].retries;
            if retries > 0 {
                let back = if k > 0 { scheduled[k - 1] } else { i };
                connections.push(json!({
                    "kind": "retry",
                    "from": wf.key(i),
                    "to": wf.key(back),
                    "max_iterations": retries,
                }));
            }
        }
    } else {
        for r in &wf.connections {
            let mut e = json!({
                "kind": if r.max_iterations.is_some() { "loop" } else { "connection" },
                "from": r.from,
                "to": r.to,
                "when": r.when.to_string(),
            });
            if let Some(k) = r.max_iterations {
                e["max_iterations"] = json!(k);
            }
            connections.push(e);
        }
        let dag = Dag::of(wf);
        for (i, next) in dag.next.iter().enumerate() {
            if next.len() > 1 {
                let mut to: Vec<&str> = next.iter().map(|&t| wf.key(t)).collect();
                to.sort_unstable();
                fan_out.push(json!({ "from": wf.key(i), "to": to }));
            }
        }
    }
    let mut driver_handoffs = Vec::new();
    for (i, s) in wf.stops.iter().enumerate() {
        for read in reads(&s.prompt) {
            let from = if read == "input" {
                Some("input")
            } else {
                wf.source(i, &read).map(|j| wf.key(j))
            };
            if let Some(from) = from {
                connections
                    .push(json!({ "kind": "data", "from": from, "to": wf.key(i), "via": read }));
            }
            // A stop's output read by a stop on another runtime is a driver handoff: the user is shown it
            // and says yes before it moves (#360, spec 10.2).
            if let Some(j) = (read != "input").then(|| wf.source(i, &read)).flatten() {
                let party = |stop: usize| {
                    let rt = wf.stops[stop].runtime;
                    driver_handoff::Party {
                        stop: wf.key(stop).to_owned(),
                        runtime: rt,
                        provider: driver_handoff::provider_of(rt)
                            .unwrap_or(rt.as_str())
                            .to_owned(),
                        account: "unresolved".to_owned(),
                    }
                };
                let context = driver_handoff::Context {
                    journey_id: String::new(),
                    plan_hash: String::new(),
                    from: party(j),
                    to: party(i),
                };
                // The plan can only tell the receivers apart by the provider a runtime implies; the
                // accounts come later, and then `needs_consent` asks about the real ones.
                if context.from.provider != context.to.provider {
                    driver_handoffs.push(json!({
                        "from": wf.key(j), "to": wf.key(i), "via": read,
                        "from_runtime": context.from.runtime.as_str(),
                        "to_runtime": context.to.runtime.as_str(),
                        "needs_consent": true,
                        "accounts": "resolved when the stop runs",
                    }));
                }
            }
        }
    }
    for (i, s) in wf.stops.iter().enumerate() {
        if let Some(p) = s.parent.as_deref().and_then(|p| wf.index(p)) {
            connections.push(json!({
                "kind": "delegation",
                "from": wf.key(p),
                "to": wf.key(i),
                "lineage": if native[i] { "native" } else { "busfactory_managed" },
            }));
        }
    }

    let limits = wf.limits.unwrap_or_default();
    let plan_only = wf.plan_only();
    let mut plan = json!({
        "kind": "busfactory.route.plan",
        "manifest_version": PLAN_VERSION,
        "compiler": format!("busfactory-route-compiler/{PLAN_VERSION}"),
        "route": {
            "name": wf.name,
            "revision": wf.revision,
            "description": wf.description,
            "source_sha256": content_hash(&super::edit::without_ui(source)),
        },
        "entry": wf.key(0),
        "runnable_now": plan_only.is_none(),
        "plan_only_because": plan_only,
        "stops": stops,
        "connections": connections,
        "fan_out": fan_out,
        "envelope": {
            "worst_case_driver_shifts": graph::worst_case_shifts(wf),
            "max_driver_shifts": limits.max_driver_shifts,
            "max_parallel": limits.max_parallel,
            "max_wall_seconds": limits.max_wall_seconds,
        },
        "approvals": {
            "required_for": wf.approvals.iter().map(|c| c.as_str()).collect::<Vec<_>>(),
            "stops": approvals,
        },
        "drivers": driver_pins,
        "prompts": prompts,
        "runtimes": runtimes,
        "jev": { "policy_revision": jev::policy_revision(), "decisions": decisions },
        "notes": notes,
    });
    if !driver_handoffs.is_empty() {
        plan["driver_handoffs"] = json!(driver_handoffs);
    }
    if wf.uses_attached() {
        // The journey takes `max_parallel` lanes at a time (one when the route names none), so that many
        // sessions are enough even where the connections are wider.
        let widest = crate::attach_pool::widest(wf);
        let lanes = limits.max_parallel.unwrap_or(1).max(1) as usize;
        plan["attached_sessions"] = json!({ "needed": widest.min(lanes), "widest": widest });
    }
    if let Some(live) = &wf.live {
        plan["live"] = json!({ "permission_mode": live.permission_mode, "mcp": live.mcp, "max_cost_usd": live.max_cost_usd });
    }
    let hash = plan_hash(&plan);
    plan["plan_hash"] = json!(hash);
    Ok(plan)
}
