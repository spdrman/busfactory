//! The file side of `/route list`, `show` and `save`. The reducer cannot read a directory, so a
//! `Command::RouteFile` reaches the terminal loop, which calls `apply` and steps the messages
//! that come back (`Msg::RoutesLoaded`, and the modal to open). Nothing here draws.

use std::path::PathBuf;
use std::time::SystemTime;

use busfactory_core::route::{self, SaveError};
use busfactory_core::state::value::{as_list, as_str, get};
use busfactory_core::state::{DRIVERS_DEFS, ROUTE_DRAFT};
use busfactory_core::{App, Command, DriverName, Msg, Redactor, RouteFile, RouteShown, Screen};
use busfactory_graph::{Graph, Value};

use crate::Ui;

/// Where the routes live and what may be shown of them.
pub struct RouteFiles {
    /// `route::dirs`: the project's first, then the user's.
    pub dirs: Vec<PathBuf>,
    /// The most of a file `show` puts on screen (`result_max_bytes`).
    pub cap: usize,
    pub redactor: Redactor,
}

/// The drivers the session has, which is what a stop may name.
fn roster<G: Graph>(app: &App<G>) -> Vec<DriverName> {
    let defs = app.graph.read_key(DRIVERS_DEFS).map_or(&[][..], as_list);
    defs.iter()
        .filter_map(|d| get(d, "name").and_then(as_str))
        .filter_map(|n| DriverName::new(n).ok())
        .collect()
}

/// The drafted TOML, if there is one.
fn draft<G: Graph>(app: &App<G>) -> Option<String> {
    match get(app.graph.read_key(ROUTE_DRAFT)?, "toml")? {
        Value::Handle(h) => app.store.text(h).map(|t| t.to_string()),
        v => as_str(v).map(str::to_owned),
    }
}

/// What the diagram does about a message the session was given (#518): `/route show` draws that
/// route, and a route the user starts is drawn once its scheduler run has begun.
pub fn follow<G: Graph>(m: &Msg, ui: &mut Ui, app: &App<G>, files: Option<&RouteFiles>) {
    let found = |name: &str| {
        route::list(&files?.dirs)
            .into_iter()
            .find(|w| w.name == *name)
    };
    // Only a scheduler run keeps a journal to follow; a chain's runs are the cards of the usual
    // diagram, which stays.
    let scheduled = |name: &str| found(name).is_some_and(|w| w.runner() == Ok("route_scheduler"));
    match m.inner() {
        Msg::Command(Command::RouteFile(RouteFile::Unpin)) => {
            // Only a pinned pane is unpinned; a transient diagram is closed with Esc.
            // A diagram shown over it stays, as the usual one.
            if ui.flow.take_if(|f| f.pinned).is_some() {
                ui.flow = ui.over.take();
            }
        }
        Msg::Command(Command::RouteFile(RouteFile::Timeline(run))) => {
            let toast = |ui: &mut Ui, said: &str| {
                ui.toast = Some((said.to_owned(), std::time::Instant::now()));
            };
            if let Some(run) = run {
                let Some((plan, seen)) = ui
                    .journals
                    .as_deref()
                    .and_then(|root| route::durable::watch(root, run))
                else {
                    return toast(ui, &format!("no journey {run} to draw a timeline of"));
                };
                let mut flow = route::distribution::flow(&plan, Some(&seen));
                flow["journey"] = seen["journey_id"].clone();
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
                    "no route is drawn, give a journey: /route timeline <journey>",
                );
            }
            ui.refresh_flow();
        }
        Msg::Command(Command::RouteFile(op @ (RouteFile::Show(words) | RouteFile::Pin(words)))) => {
            let (name, run) = words
                .split_once(' ')
                .map_or((words.as_str(), None), |(name, run)| {
                    (name, Some(run.trim()))
                });
            let Some(plan) = found(name)
                .and_then(|w| w.text)
                .and_then(|text| route::distribution::plan_with_roster(&text, name, &roster(app)))
            else {
                if matches!(op, RouteFile::Pin(_)) {
                    let said = format!("no route named {name} to pin (/route list)");
                    ui.toast = Some((said, std::time::Instant::now()));
                }
                return;
            };
            let mut flow = route::distribution::flow(&plan, None);
            // The stand-ins the plan was compiled against have no model; the session's drivers do.
            let defs = app.graph.read_key(DRIVERS_DEFS).map_or(&[][..], as_list);
            for stop in flow["stops"].as_array_mut().into_iter().flatten() {
                let model = defs
                    .iter()
                    .find(|d| get(d, "name").and_then(as_str) == stop["driver"].as_str())
                    .and_then(|d| get(d, "model").and_then(as_str));
                if let Some(model) = model.filter(|_| stop["model"] == "inherit") {
                    stop["model"] = model.into();
                }
            }
            if let Some(f) = files {
                f.redactor.redact_json(&mut flow);
            }
            flow["pin"] = matches!(op, RouteFile::Pin(_)).into();
            if let Some(run) = run {
                let journal = ui
                    .leadless
                    .as_ref()
                    .and_then(|(tool, _)| {
                        tool.leadless_journeys()
                            .into_iter()
                            .find(|r| r.journey.to_string() == run)
                    })
                    .and_then(|r| ui.journal_of(&r))
                    .or_else(|| uuid::Uuid::parse_str(run).ok().map(|j| j.to_string()));
                let Some(journal) = journal else {
                    let said = format!("no journey {run} to follow");
                    ui.toast = Some((said, std::time::Instant::now()));
                    return;
                };
                flow["journey"] = journal.into();
            }
            ui.open_flow(&flow, None);
        }
        Msg::Command(Command::Route { name, .. }) if scheduled(name) => {
            ui.awaited_journey = Some((name.clone(), tokio::time::Instant::now()));
        }
        // The first prompt of a session may be `/route <name> <input>`, which starts its lead.
        Msg::SubmitPrompt { text } => {
            let name = text
                .strip_prefix("/route ")
                .and_then(|rest| rest.split_whitespace().next());
            if let Some(name) = name.filter(|n| scheduled(n)) {
                ui.awaited_journey = Some((name.to_owned(), tokio::time::Instant::now()));
            }
        }
        _ => {}
    }
}

/// What `op` does, as messages for the loop to stop. `at` stamps a saved file.
pub fn apply<G: Graph>(
    op: &RouteFile,
    app: &App<G>,
    files: &RouteFiles,
    at: SystemTime,
) -> Vec<Msg> {
    let loaded = |shown: Option<RouteShown>, said: Option<String>| Msg::RoutesLoaded {
        rows: route::rows(&files.dirs),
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
        RouteFile::List => vec![loaded(None, None), open(Screen::Routes)],
        RouteFile::Pin(_) | RouteFile::Unpin | RouteFile::Timeline(_) => Vec::new(),
        RouteFile::Show(words) => {
            let name = &words
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_owned();
            let Some(found) = route::list(&files.dirs)
                .into_iter()
                .find(|f| f.name == *name)
            else {
                return vec![refused(format!("no route named {name} (/route list)"))];
            };
            let Some(raw) = found.text.clone() else {
                let why = found
                    .parsed
                    .err()
                    .map(|e| e.to_string())
                    .unwrap_or_default();
                return vec![refused(format!("{}: {why}", found.path.display()))];
            };
            let (_, mut line) = route::summarise(&raw, name, &roster);
            if found.bundle.is_some() {
                line = format!("{line}, from {}", found.source());
            }
            // The same answer the CLI and MCP give (#499): the runner, or why neither can start it.
            match found.runner() {
                Ok("route_scheduler") => line = format!("{line}, runs on the route scheduler"),
                Ok(_) => {}
                Err(why) => line = format!("{line}; not runnable: {why}"),
            }
            // A file can hold escape sequences; the modal draws none of them.
            let mut text =
                busfactory_core::text::strip_ansi(&files.redactor.redact(&raw)).into_owned();
            // The same view `route_show_in_session` gives (#500), above the file.
            if let Some(view) = route::distribution::plan_with_roster(&raw, name, &roster)
                .map(|plan| route::distribution::panel(&plan, None))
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
            let shown = RouteShown {
                name: name.clone(),
                text,
                summary: line,
            };
            vec![loaded(Some(shown), None), open(Screen::RouteShow)]
        }
        RouteFile::Save { name, user, force } => {
            let Some(text) = draft(app) else {
                return vec![refused(
                    "route save: there is no drafted route, /route new <goal> makes one".into(),
                )];
            };
            if files.redactor.redact(&text).as_ref() != text.as_str() {
                return vec![refused("route save: the draft contains something that looks like a credential, nothing was written".into())];
            }
            match route::save(&files.dirs, *user, name, &text, *force, &roster, at) {
                Ok(path) => vec![loaded(
                    None,
                    Some(format!("saved route {name} to {}", path.display())),
                )],
                Err(SaveError::Invalid(problems)) => {
                    let lines: Vec<String> = problems
                        .iter()
                        .map(|p| {
                            let stop = p.stop.map_or(String::new(), |n| format!("stop {n}: "));
                            let field = p
                                .field
                                .as_deref()
                                .map_or(String::new(), |f| format!("{f}: "));
                            format!("{stop}{field}{}", p.message)
                        })
                        .collect();
                    let shown = RouteShown {
                        name: name.clone(),
                        text: lines.join("\n"),
                        summary: format!("not saved: the draft has {} error(s)", lines.len()),
                    };
                    vec![loaded(Some(shown), None), open(Screen::RouteShow)]
                }
                Err(e) => vec![refused(format!("route save: {e}"))],
            }
        }
    }
}
