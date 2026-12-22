//! The file side of `/workflow list`, `show` and `save`. The reducer cannot read a directory, so a
//! `Command::WorkflowFile` reaches the terminal loop, which calls `apply` and steps the messages
//! that come back (`Msg::WorkflowsLoaded`, and the modal to open). Nothing here draws.

use std::path::PathBuf;
use std::time::SystemTime;

use busfactory_core::state::value::{as_list, as_str, get};
use busfactory_core::state::{AGENTS_DEFS, WORKFLOW_DRAFT};
use busfactory_core::workflow::{self, SaveError};
use busfactory_core::{
    AgentName, App, Command, Msg, Redactor, Screen, WorkflowFile, WorkflowShown,
};
use busfactory_graph::{Graph, Value};

use crate::Ui;

/// Where the workflows live and what may be shown of them.
pub struct WorkflowFiles {
    /// `workflow::dirs`: the project's first, then the user's.
    pub dirs: Vec<PathBuf>,
    /// The most of a file `show` puts on screen (`result_max_bytes`).
    pub cap: usize,
    pub redactor: Redactor,
}

/// The agents the session has, which is what a step may name.
fn roster<G: Graph>(app: &App<G>) -> Vec<AgentName> {
    let defs = app.graph.read_key(AGENTS_DEFS).map_or(&[][..], as_list);
    defs.iter()
        .filter_map(|d| get(d, "name").and_then(as_str))
        .filter_map(|n| AgentName::new(n).ok())
        .collect()
}

/// The drafted TOML, if there is one.
fn draft<G: Graph>(app: &App<G>) -> Option<String> {
    match get(app.graph.read_key(WORKFLOW_DRAFT)?, "toml")? {
        Value::Handle(h) => app.store.text(h).map(|t| t.to_string()),
        v => as_str(v).map(str::to_owned),
    }
}

/// What the diagram does about a message the session was given (#518): `/workflow show` draws that
/// workflow, and a workflow the user starts is drawn once its scheduler run has begun.
pub fn follow<G: Graph>(m: &Msg, ui: &mut Ui, app: &App<G>, files: Option<&WorkflowFiles>) {
    let found = |name: &str| {
        workflow::list(&files?.dirs)
            .into_iter()
            .find(|w| w.name == *name)
    };
    // Only a scheduler run keeps a journal to follow; a chain's runs are the cards of the usual
    // diagram, which stays.
    let scheduled = |name: &str| found(name).is_some_and(|w| w.runner() == Ok("scheduler"));
    match m.inner() {
        Msg::Command(Command::WorkflowFile(WorkflowFile::Unpin)) => {
            // Only a pinned pane is unpinned; a transient diagram is closed with Esc.
            // A diagram shown over it stays, as the usual one.
            if ui.flow.take_if(|f| f.pinned).is_some() {
                ui.flow = ui.over.take();
            }
        }
        Msg::Command(Command::WorkflowFile(WorkflowFile::Timeline(run))) => {
            let toast = |ui: &mut Ui, said: &str| {
                ui.toast = Some((said.to_owned(), std::time::Instant::now()));
            };
            if let Some(run) = run {
                let Some((plan, seen)) = ui
                    .journals
                    .as_deref()
                    .and_then(|root| workflow::durable::watch(root, run))
                else {
                    return toast(ui, &format!("no run {run} to draw a timeline of"));
                };
                let mut flow = workflow::distribution::flow(&plan, Some(&seen));
                flow["run"] = seen["run_id"].clone();
                let over = ui.flow.as_ref().is_some_and(|f| f.pinned);
                ui.open_flow(&flow, None);
                if let Some(f) = if over {
                    ui.over.as_mut()
                } else {
                    ui.flow.as_mut()
                } {
                    f.timeline = true;
                    f.routing = false;
                }
            } else if let Some(f) = ui.flow.as_mut() {
                f.timeline = true;
                f.routing = false;
            } else {
                return toast(
                    ui,
                    "no workflow is drawn, give a run: /workflow timeline <run>",
                );
            }
            ui.refresh_flow();
        }
        Msg::Command(Command::WorkflowFile(
            op @ (WorkflowFile::Show(words) | WorkflowFile::Pin(words)),
        )) => {
            let (name, run) = words
                .split_once(' ')
                .map_or((words.as_str(), None), |(name, run)| {
                    (name, Some(run.trim()))
                });
            let Some(plan) = found(name).and_then(|w| w.text).and_then(|text| {
                workflow::distribution::plan_with_roster(&text, name, &roster(app))
            }) else {
                if matches!(op, WorkflowFile::Pin(_)) {
                    let said = format!("no workflow named {name} to pin (/workflow list)");
                    ui.toast = Some((said, std::time::Instant::now()));
                }
                return;
            };
            let mut flow = workflow::distribution::flow(&plan, None);
            // The stand-ins the plan was compiled against have no model; the session's agents do.
            let defs = app.graph.read_key(AGENTS_DEFS).map_or(&[][..], as_list);
            for step in flow["steps"].as_array_mut().into_iter().flatten() {
                let model = defs
                    .iter()
                    .find(|d| get(d, "name").and_then(as_str) == step["agent"].as_str())
                    .and_then(|d| get(d, "model").and_then(as_str));
                if let Some(model) = model.filter(|_| step["model"] == "inherit") {
                    step["model"] = model.into();
                }
            }
            if let Some(f) = files {
                f.redactor.redact_json(&mut flow);
            }
            flow["pin"] = matches!(op, WorkflowFile::Pin(_)).into();
            if let Some(run) = run {
                let journal = ui
                    .leadless
                    .as_ref()
                    .and_then(|(tool, _)| {
                        tool.leadless_runs()
                            .into_iter()
                            .find(|r| r.run.to_string() == run)
                    })
                    .and_then(|r| ui.journal_of(&r))
                    .or_else(|| uuid::Uuid::parse_str(run).ok().map(|j| j.to_string()));
                let Some(journal) = journal else {
                    let said = format!("no run {run} to follow");
                    ui.toast = Some((said, std::time::Instant::now()));
                    return;
                };
                flow["run"] = journal.into();
            }
            ui.open_flow(&flow, None);
        }
        Msg::Command(Command::Workflow { name, .. }) if scheduled(name) => {
            ui.awaited_run = Some((name.clone(), tokio::time::Instant::now()));
        }
        // The first prompt of a session may be `/workflow <name> <input>`, which starts its lead.
        Msg::SubmitPrompt { text } => {
            let name = text
                .strip_prefix("/workflow ")
                .and_then(|rest| rest.split_whitespace().next());
            if let Some(name) = name.filter(|n| scheduled(n)) {
                ui.awaited_run = Some((name.to_owned(), tokio::time::Instant::now()));
            }
        }
        _ => {}
    }
}

/// What `op` does, as messages for the loop to step. `at` stamps a saved file.
pub fn apply<G: Graph>(
    op: &WorkflowFile,
    app: &App<G>,
    files: &WorkflowFiles,
    at: SystemTime,
) -> Vec<Msg> {
    let loaded = |shown: Option<WorkflowShown>, said: Option<String>| Msg::WorkflowsLoaded {
        rows: workflow::rows(&files.dirs),
        shown,
        said,
    };
    let open = |screen| Msg::Command(Command::OpenScreen(screen));
    // The reducer logs `io error in <context>`, so the sentence goes in the context.
    let refused = |why: String| Msg::IoError {
        context: why,
        error: String::new(),
    };
    let roster = roster(app);
    match op {
        WorkflowFile::List => vec![loaded(None, None), open(Screen::Workflows)],
        WorkflowFile::Pin(_) | WorkflowFile::Unpin | WorkflowFile::Timeline(_) => Vec::new(),
        WorkflowFile::Show(words) => {
            let name = &words
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_owned();
            let Some(found) = workflow::list(&files.dirs)
                .into_iter()
                .find(|f| f.name == *name)
            else {
                return vec![refused(format!(
                    "no workflow named {name} (/workflow list)"
                ))];
            };
            let Some(raw) = found.text.clone() else {
                let why = found
                    .parsed
                    .err()
                    .map(|e| e.to_string())
                    .unwrap_or_default();
                return vec![refused(format!("{}: {why}", found.path.display()))];
            };
            let (_, mut line) = workflow::summarise(&raw, name, &roster);
            if found.bundle.is_some() {
                line = format!("{line}, from {}", found.source());
            }
            // The same answer the CLI and MCP give (#499): the runner, or why neither can start it.
            match found.runner() {
                Ok("scheduler") => line = format!("{line}, runs on the scheduler"),
                Ok(_) => {}
                Err(why) => line = format!("{line}; not runnable: {why}"),
            }
            // A file can hold escape sequences; the modal draws none of them.
            let mut text =
                busfactory_core::text::strip_ansi(&files.redactor.redact(&raw)).into_owned();
            // The same view `workflow_show_in_session` gives (#500), above the file.
            if let Some(view) = workflow::distribution::plan_with_roster(&raw, name, &roster)
                .map(|plan| workflow::distribution::panel(&plan, None))
            {
                let tree: Vec<String> = view["rows"]
                    .as_array()
                    .map_or(&[][..], Vec::as_slice)
                    .iter()
                    .map(|r| {
                        let cell = |i: usize| r[i].as_str().unwrap_or("");
                        format!(
                            "{:<40} {:<10} {:<10} {} {}",
                            cell(0),
                            cell(1),
                            cell(3),
                            cell(5),
                            cell(6)
                        )
                        .trim_end()
                        .to_owned()
                    })
                    .collect();
                let message = view["message"].as_str().unwrap_or("");
                let block = format!(
                    "# how the work is spread\n{message}\n\n{}\n",
                    tree.join("\n")
                );
                let block =
                    busfactory_core::text::strip_ansi(&files.redactor.redact(&block)).into_owned();
                text = format!("{block}\n{text}");
            }
            let line = busfactory_core::text::strip_ansi(&line).into_owned();
            if text.len() > files.cap {
                let mut cut = files.cap;
                while !text.is_char_boundary(cut) {
                    cut -= 1;
                }
                text.truncate(cut);
                text.push_str("\n... cut here");
            }
            let shown = WorkflowShown {
                name: name.clone(),
                text,
                summary: line,
            };
            vec![loaded(Some(shown), None), open(Screen::WorkflowShow)]
        }
        WorkflowFile::Save { name, user, force } => {
            let Some(text) = draft(app) else {
                return vec![refused(
                    "workflow save: there is no drafted workflow, /workflow new <goal> makes one"
                        .into(),
                )];
            };
            if files.redactor.redact(&text).as_ref() != text.as_str() {
                return vec![refused("workflow save: the draft contains something that looks like a credential, nothing was written".into())];
            }
            match workflow::save(&files.dirs, *user, name, &text, *force, &roster, at) {
                Ok(path) => vec![loaded(
                    None,
                    Some(format!("saved workflow {name} to {}", path.display())),
                )],
                Err(SaveError::Invalid(problems)) => {
                    let lines: Vec<String> = problems
                        .iter()
                        .map(|p| {
                            let step = p.step.map_or(String::new(), |n| format!("step {n}: "));
                            let field = p
                                .field
                                .as_deref()
                                .map_or(String::new(), |f| format!("{f}: "));
                            format!("{step}{field}{}", p.message)
                        })
                        .collect();
                    let shown = WorkflowShown {
                        name: name.clone(),
                        text: lines.join("\n"),
                        summary: format!("not saved: the draft has {} error(s)", lines.len()),
                    };
                    vec![loaded(Some(shown), None), open(Screen::WorkflowShow)]
                }
                Err(e) => vec![refused(format!("workflow save: {e}"))],
            }
        }
    }
}
