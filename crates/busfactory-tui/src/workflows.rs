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
        WorkflowFile::Show(name) => {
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
            if let Some(view) =
                workflow::distribution::panel_with_roster(&raw, name, &roster)
            {
                let tree: Vec<String> = view["rows"]
                    .as_array()
                    .map_or(&[][..], Vec::as_slice)
                    .iter()
                    .map(|r| {
                        let cell = |i: usize| r[i].as_str().unwrap_or("");
                        format!("{:<40} {:<10} {:<10} {} {}", cell(0), cell(1), cell(3), cell(5), cell(6))
                            .trim_end()
                            .to_owned()
                    })
                    .collect();
                let message = view["message"].as_str().unwrap_or("");
                let block = format!("# how the work is spread\n{message}\n\n{}\n", tree.join("\n"));
                let block = busfactory_core::text::strip_ansi(&files.redactor.redact(&block)).into_owned();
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
