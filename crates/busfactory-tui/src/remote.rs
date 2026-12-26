//! A client of `busfactory mcp` driving this session (#274). Whatever it sends becomes the messages
//! the keyboard would have produced for the same line, through the same parser (`commands::send`),
//! and is stepped through the same `step` a key's messages take, wrapped in `Msg::Via` so the log,
//! the run's meta and the transcript say who sent it.
//!
//! What stays the keyboard's is decided by what a line would do (`effect`), never by the
//! command's name, so an alias or a later command is covered: ending the session, any
//! confirmation (`/logout`, `/clear`, `/cancel` on the lead), writing files, opening a screen with
//! live letter keys that `remote_answer` has no answer for (those it has are answered as data, #471), and opening or closing an
//! inert one (help, cost, status) while the user has a screen open or is typing (`busy`). A permission
//! prompt is answered by a client only when the session was started with `--control-permission`,
//! and `/login` opens a masked key entry, which is the keyboard's too.

use std::time::Instant;

use busfactory_core::attach::{Accepted, Shown};
use busfactory_core::remote::{client_name, Ask, Remote};
use busfactory_core::state::value::{as_i64, as_list, as_str, get, value_to_json};
use busfactory_core::state::{shift_key, PERMISSIONS_OPEN, SHIFTS_ORDER};
use busfactory_core::{
    App, BusfactoryError, ClientEvent, Command, Decision, ModelTarget, Msg, PermissionId,
    RouteFile, Screen, ShiftId, UiIntent,
};
use busfactory_graph::{Graph, Value};
use serde_json::{json, Value as Json};

use crate::app::StepFn;
use crate::commands::{self, McpCmd};
use crate::input::Context;
use crate::prompt::Sent;
use crate::ui::Ui;

/// The most of a transcript one read returns: its last 32 KiB.
const LEAD_RUNNING: &str = "a lead is running in this session, and a route started through it is read again by the lead, so attached_route_run starts a route only while no lead runs; nothing was started";
const TRANSCRIPT_MAX: usize = 32 * 1024;
/// Session log rows one read returns without a `limit`, newest last.
const LOG_ROWS: usize = 100;
const DEPOT_PASSENGERS_MAX: usize = 256;

/// What a message would do that a client may not do on its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Effect {
    None,
    /// Ends the session (or opens the outcome prompt on the way to ending it).
    Quits,
    /// Opens a confirmation, or is the destructive step one stands for.
    Confirms,
    /// Writes files: a route, a transfer, the logbook.
    Writes,
    /// Opens a screen that takes no key but the one that closes it (help, cost, a status card),
    /// or closes one: refused only while the user is in the middle of something.
    Screen,
    /// Opens a screen or menu with live letter keys, or moves the focus to a pane that has them.
    /// The user's next keystroke would answer it, so it is refused from a client at all.
    Keys,
}

/// What `m` would do. The matches name every variant on purpose: a new command or intent does
/// not compile until somebody decides what it means for a client.
fn effect(m: &Msg) -> Effect {
    match m {
        Msg::Command(c) => match c {
            Command::Quit { .. } => Effect::Quits,
            Command::OpenScreen(screen) => match screen {
                Screen::ConfirmLogout(_) | Screen::ConfirmClear | Screen::ConfirmCancel(_) => {
                    Effect::Confirms
                }
                Screen::ShiftStatus(_)
                | Screen::InstructorStatus
                | Screen::NavigatorStatus
                | Screen::Cost => Effect::Screen,
                Screen::Drivers
                | Screen::Accounts
                | Screen::Models(_)
                | Screen::Providers
                | Screen::Routes
                | Screen::RouteShow
                | Screen::Runs
                // Its letter keys act on jobs (#421, #422).
                | Screen::Depot
                | Screen::Telemetry => Effect::Keys,
            },
            Command::Clear => Effect::Confirms,
            Command::RouteFile(RouteFile::Save { .. })
            | Command::LogbookUpdate { .. }
            | Command::CreateTransfer { .. } => Effect::Writes,
            Command::RouteAuthor { write, .. } => {
                if *write {
                    Effect::Writes
                } else {
                    Effect::None
                }
            }
            // The loop answers these with a screen.
            Command::RouteFile(
                RouteFile::List
                | RouteFile::Show(_)
                | RouteFile::Pin(_)
                | RouteFile::Unpin
                | RouteFile::Timeline(_),
            )
            | Command::Runs(_)
            | Command::Sessions(_) => Effect::Keys,
            Command::CloseModal | Command::OpenHelp => Effect::Screen,
            Command::OpenTranscript(_)
            | Command::OpenPalette
            | Command::Permission { .. }
            | Command::Focus(_) => Effect::Keys,
            Command::AssignDriver { .. }
            | Command::Background { .. }
            | Command::Fork { .. }
            | Command::Cancel { .. }
            | Command::Resume { .. }
            | Command::SendMessage { .. }
            | Command::Retry { .. }
            | Command::Scroll(..)
            | Command::Select(..)
            | Command::PaletteText(_)
            | Command::Route { .. }
            | Command::Compact { .. }
            | Command::LogFilter(_)
            | Command::SetModel { .. } => Effect::None,
        },
        Msg::Ui(intent) => match intent {
            UiIntent::CloseMenu => Effect::Screen,
            UiIntent::Open(_)
            | UiIntent::ShowPermission
            | UiIntent::OpenMenu { .. }
            | UiIntent::Transcript(_)
            | UiIntent::Focus(_)
            | UiIntent::FocusNext
            | UiIntent::FocusPrev => Effect::Keys,
            UiIntent::Select(..)
            | UiIntent::Scroll { .. }
            | UiIntent::ToggleRail
            | UiIntent::SetRailWidth(_)
            | UiIntent::SetLogRows(_)
            | UiIntent::ToggleFollow
            | UiIntent::MenuSelect(_)
            | UiIntent::Mem(_)
            | UiIntent::Loaded(_)
            | UiIntent::Pick(_) => Effect::None,
        },
        Msg::Via { msg, .. } => effect(msg),
        _ => Effect::None,
    }
}

/// What the user is in the middle of, if anything: a screen or a menu open, a field being edited,
/// the log filter or the prompt line being typed. A client may not open a screen under that.
pub fn busy(cx: &Context, ui: &Ui) -> Option<&'static str> {
    busy_screen(cx, ui)
        .or_else(|| (!ui.prompt.is_empty()).then_some("the user is typing on the prompt line"))
}

/// `busy` without the prompt line: what a first request may not open its pop-up over.
fn busy_screen(cx: &Context, ui: &Ui) -> Option<&'static str> {
    if cx.chrome.modal.is_some() {
        Some("the user has a screen open")
    } else if cx.chrome.menu_open {
        Some("the user has a menu open")
    } else if ui.entry.is_some() {
        Some("the user is editing a field")
    } else if ui.filter_edit {
        Some("the user is typing the log filter")
    } else {
        None
    }
}

/// The messages of a line a client sent, unless one of them would do what only the keyboard may.
fn checked(line: &str, msgs: Vec<Msg>, busy: Option<&str>) -> Result<Vec<Msg>, String> {
    let word = line.split_whitespace().next().unwrap_or(line);
    // What clients may do is the keyboard's alone: a client that could send `/mcp unlock` would
    // unlock itself (#476).
    if word == "/mcp" {
        return Err("/mcp is the keyboard's: a client that could send it could unlock itself, so only the keyboard can change what clients may do (capability_list shows it, and capability_allow switches a capability on for an accepted client)".into());
    }
    let effects: Vec<Effect> = msgs.iter().map(effect).collect();
    // The MCP tool that does the job, or the plain fact that none does yet.
    let covered_by = || {
        let has = |f: fn(&Command) -> bool| {
            msgs.iter()
                .any(|m| matches!(m.inner(), Msg::Command(c) if f(c)))
        };
        if has(|c| matches!(c, Command::OpenScreen(Screen::ConfirmCancel(_)))) {
            "session_cancel cancels a driver, the lead's confirmation stays the keyboard's"
        } else if has(|c| matches!(c, Command::RouteFile(RouteFile::Pin(_) | RouteFile::Unpin))) {
            "route_show_in_session with pin (--allow present) pins a route"
        } else if has(|c| matches!(c, Command::RouteFile(RouteFile::Save { .. }))) {
            "route_create and route_update (--allow write) cover it"
        } else if has(|c| matches!(c, Command::CreateTransfer { .. })) {
            "transfer_create writes a transfer (--allow transfer-create)"
        } else if has(|c| matches!(c, Command::LogbookUpdate { .. })) {
            "logbook_new and logbook_update cover it (--allow logbook-new, --allow logbook-update)"
        } else if has(|c| matches!(c, Command::OpenScreen(Screen::Depot))) {
            "depot_passengers, depot_status and depot_buses (--depot) cover it"
        } else if has(|c| matches!(c, Command::Permission { .. }))
            || msgs
                .iter()
                .any(|m| matches!(m.inner(), Msg::Ui(UiIntent::ShowPermission)))
        {
            "session_status lists the prompts and session_permission answers one (--allow permission)"
        } else if has(|c| matches!(c, Command::Runs(_))) {
            "recorded_runs_list and recorded_runs_inspect cover it"
        } else {
            "no MCP tool covers it yet"
        }
    };
    if effects.contains(&Effect::Quits) {
        return Err(format!(
            "{word} would end the session, and only the keyboard can do that ({})",
            covered_by()
        ));
    }
    if effects.contains(&Effect::Confirms) {
        return Err(format!(
            "{word} asks for a confirmation, and only the keyboard can give one ({})",
            covered_by()
        ));
    }
    if effects.contains(&Effect::Writes) {
        return Err(format!(
            "{word} writes files, which only the keyboard can do from a session ({})",
            covered_by()
        ));
    }
    if effects.contains(&Effect::Keys) {
        return Err(format!(
            "{word} would open a screen or menu the user's next key answers, so only the keyboard can do that ({})",
            covered_by()
        ));
    }
    if let (true, Some(busy)) = (effects.contains(&Effect::Screen), busy) {
        return Err(format!(
            "{word} would open or change a screen while {busy}, so only the keyboard can do that now"
        ));
    }
    Ok(msgs)
}

fn sent(s: Sent) -> Result<Vec<Msg>, String> {
    match s {
        Sent::Msgs(m) => Ok(m),
        Sent::Login(..) => {
            Err("/login opens a masked key entry, which is for the keyboard only".into())
        }
        Sent::Bad(why) => Err(why),
    }
}

/// One word naming a run the way `@target` does: an id or a unique prefix, a driver, `lead`.
fn shift_word(run: &str) -> Result<&str, String> {
    let word = run.trim().trim_start_matches('@');
    if word.is_empty() || word.contains(char::is_whitespace) {
        return Err("shift is one word: an id, a prefix of one, a driver name or lead".into());
    }
    Ok(word)
}

/// The run `run` names, or the lead without one.
fn resolve(run: Option<&str>, cx: &Context) -> Result<ShiftId, String> {
    let env = cx.env(&cx.routes);
    let target = match run {
        None => ModelTarget::Lead,
        Some(r) => commands::parse_target(&format!("@{}", shift_word(r)?), &env)?.0,
    };
    match target {
        ModelTarget::Run(r) => Ok(r),
        ModelTarget::Lead => env
            .lead
            .ok_or_else(|| "the session has no lead yet".to_owned()),
        _ => Err("the instructor and the navigator are seats, not shifts".into()),
    }
}

/// The messages `ask` stands for: what Enter on the prompt line gives for the same text, or what
/// the permission modal's key gives. A read asks for none. `busy` is what the user is in the
/// middle of (`busy()`). `Err` is the sentence for the client.
pub fn msgs(
    ask: &Ask,
    cx: &Context,
    permission: bool,
    busy: Option<&str>,
) -> Result<Vec<Msg>, String> {
    let env = cx.env(&cx.routes);
    match ask {
        // The attachment calls are answered by `handle`, never turned into messages.
        Ask::Status
        | Ask::Transcript { .. }
        | Ask::Attach { .. }
        | Ask::Resume { .. }
        | Ask::NextStop
        | Ask::StopResult { .. }
        | Ask::StopAck { .. }
        | Ask::StopToolCall { .. }
        | Ask::AttachedRouteRun { .. }
        | Ask::AttachedPlan { .. }
        | Ask::AttachedJourneyStatus { .. }
        | Ask::AttachedJourneyCancel { .. }
        | Ask::AttachedJourneyResume { .. }
        | Ask::Capability { .. }
        | Ask::Capabilities { .. }
        | Ask::Tool { .. }
        | Ask::DepotRegister { .. }
        | Ask::Present { .. } => Ok(Vec::new()),
        Ask::Send { text } => {
            let text = text.trim();
            if text.is_empty() {
                return Err("the prompt is empty".into());
            }
            if text.starts_with('/') {
                return Err("a slash line is a command: send it with session_command".into());
            }
            checked(text, sent(commands::send(text, &env))?, busy)
        }
        Ask::Command { line } => {
            let line = line.trim();
            if !line.starts_with('/') {
                return Err("a command is a slash line such as /model haiku; a prompt goes through session_send".into());
            }
            // The command acts as soon as it is parsed, so it is stopped here: a tool a client adds
            // goes through tool_add, which starts it at ask, and allowing one is the keyboard's.
            if line.split_whitespace().next() == Some("/tool") {
                return Err("/tool is the keyboard's: a client uses tool_add, tool_list and tool_remove (--allow tools)".into());
            }
            checked(line, sent(commands::send(line, &env))?, busy)
        }
        // As typed; on the lead that is a confirmation, so the keyboard's.
        Ask::Cancel { shift } => {
            let line = format!("/cancel @{}", shift_word(shift)?);
            checked(&line, sent(commands::send(&line, &env))?, busy)
        }
        Ask::Permission { id, decision } => {
            if !permission {
                return Err("a permission prompt is answered at the keyboard: this session was not started with --control-permission".into());
            }
            let id: PermissionId = id
                .parse()
                .map_err(|_| "id is not a permission id".to_owned())?;
            // The keyboard answers the prompt the modal shows, and so does a client.
            if cx.permission != Some(id) {
                return Err(format!("no open permission prompt {id} on screen"));
            }
            let decision = match decision.as_str() {
                "allow" => Decision::Allow,
                "allow_session" => Decision::AllowSession,
                "deny" => Decision::Deny,
                other => {
                    return Err(format!(
                        "decision {:?}: want allow, allow_session or deny",
                        client_name(other)
                    ))
                }
            };
            Ok(vec![Msg::Command(busfactory_core::Command::Permission {
                id,
                decision,
            })])
        }
    }
}

/// Every shift id in order (the lead is first), and the lead's id while it is at work.
fn lead<G: Graph>(app: &App<G>) -> (Vec<String>, Option<String>) {
    let runs: Vec<String> = app
        .graph
        .read_key(SHIFTS_ORDER)
        .map_or(&[][..], as_list)
        .iter()
        .filter_map(as_str)
        .map(str::to_owned)
        .collect();
    let at_work = runs.first().filter(|r| {
        let status = app.graph.read_key(&shift_key(r, "status"));
        !matches!(
            status.and_then(as_str),
            Some("completed" | "partial" | "failed" | "cancelled" | "denied")
        )
    });
    let at_work = at_work.cloned();
    (runs, at_work)
}

/// One shift as `session_status` shows it.
fn shift_row<G: Graph>(g: &G, run: ShiftId) -> Json {
    let meta = g.read_key(&shift_key(run, "meta"));
    let field = |k: &str| {
        meta.and_then(|m| get(m, k))
            .and_then(as_str)
            .unwrap_or("")
            .to_owned()
    };
    let status = g
        .read_key(&shift_key(run, "status"))
        .and_then(as_str)
        .unwrap_or("");
    let mut row = json!({"shift": run.to_string(), "driver": field("driver"), "model": field("model"), "status": status});
    if !field("via").is_empty() {
        row["via"] = json!(field("via"));
        row["client"] = json!(field("client"));
    }
    row
}

fn text_of(app: &App<impl Graph>, v: Option<&Value>) -> String {
    match v {
        Some(Value::Handle(h)) => app.store.text(h).map(|t| t.to_string()).unwrap_or_default(),
        Some(v) => as_str(v).unwrap_or("").to_owned(),
        None => String::new(),
    }
}

/// What the screen holds: the lead, the cards, the open permission prompts and the client.
pub fn status<G: Graph>(
    app: &App<G>,
    client: Option<&str>,
    attach: &busfactory_core::attach::Attachments,
) -> Json {
    let cx = Context::read(&app.graph);
    let cards: Vec<Json> = cx
        .runs
        .iter()
        .filter(|(r, _)| Some(*r) != cx.lead_shift)
        .map(|(r, _)| shift_row(&app.graph, *r))
        .collect();
    let permissions: Vec<Json> = app
        .graph
        .read_key(PERMISSIONS_OPEN)
        .map_or(&[][..], as_list)
        .iter()
        .map(|p| {
            let f = |k: &str| get(p, k).and_then(as_str).unwrap_or("").to_owned();
            json!({"id": f("id"), "shift": f("shift"), "driver": f("driver"), "tool": f("tool"), "summary": text_of(app, get(p, "summary"))})
        })
        .collect();
    json!({
        "lead": cx.lead_shift.map(|r| shift_row(&app.graph, r)),
        "cards": cards,
        "permissions": permissions,
        "client": client,
        // The attached stops of a route: queued, running or ended, and the session each is on.
        "attached_queue": attach.queue(),
        // How many sessions are attached and in the pool right now: `route plan` reads it.
        "attached_sessions": attach.status()["pool"].as_array().map_or(0, Vec::len),
        // What they can hold at once between them (each one's capacity, #532): the plan's width is counted in it.
        "attached_capacity": attach.status()["pool"].as_array().map_or(0, |p| p.iter().filter_map(|s| s["capacity"].as_u64()).sum::<u64>()),
    })
}

/// A shift's transcript as text (its last 32 KiB) and the session log's last `limit` rows (100 by
/// default, newest last) at or after `since`, as plain JSON (#495).
pub fn transcript<G: Graph>(
    app: &App<G>,
    run: Option<&str>,
    limit: Option<usize>,
    since: Option<i64>,
) -> Result<Json, String> {
    let cx = Context::read(&app.graph);
    let id = resolve(run, &cx)?;
    let mut text = String::new();
    if let Some(Value::Handle(h)) = app.graph.read_key(&shift_key(id, "blocks")) {
        for b in app.store.blocks(h.id) {
            text.push_str(&b.text);
            text.push('\n');
        }
        text.push_str(&app.store.tail(h.id));
    }
    let total = text.len();
    if total > TRANSCRIPT_MAX {
        let mut start = total - TRANSCRIPT_MAX;
        while !text.is_char_boundary(start) {
            start += 1;
        }
        text = text[start..].to_owned();
    }
    let mut log: Vec<Json> = app
        .store
        .log_rows(usize::MAX)
        .iter()
        .filter(|r| since.is_none_or(|t| get(r, "at").and_then(as_i64).is_some_and(|at| at >= t)))
        .map(|r| {
            let mut row = value_to_json(r);
            mask_json(&mut row);
            row
        })
        .collect();
    log.drain(..log.len().saturating_sub(limit.unwrap_or(LOG_ROWS)));
    Ok(
        json!({"shift": id.to_string(), "transcript": text, "bytes": total, "cut": total > TRANSCRIPT_MAX, "log": log}),
    )
}

/// `text` with the four characters after `code ` and after `/attach accept ` hidden. The
/// acceptance code is on the user's screen, and the log a client can read must not carry it (#322).
/// The key counts only as a whole word: in `claude-code connected` or `decode connected` the
/// `code ` is the end of a name and the words after it stay readable (#498).
fn mask_codes(text: &str) -> String {
    let mut out = text.to_owned();
    for key in ["code ", "/attach accept "] {
        let mut from = 0;
        while let Some(at) = out[from..].find(key) {
            let at = from + at;
            let start = at + key.len();
            let in_word = out[..at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '-' || c == '_');
            if in_word {
                from = start;
                continue;
            }
            let end = out[start..]
                .char_indices()
                .nth(4)
                .map_or(out.len(), |(i, _)| start + i);
            out.replace_range(start..end, "****");
            from = start + 4;
        }
    }
    out
}

/// `mask_codes` over every string in `v`.
fn mask_json(v: &mut Json) {
    match v {
        Json::String(t) => *t = mask_codes(t),
        Json::Array(a) => a.iter_mut().for_each(mask_json),
        Json::Object(o) => o.values_mut().for_each(mask_json),
        _ => {}
    }
}

/// One event from the control socket: a connection said on screen, or a call answered on its
/// `reply`. A call's messages go through `step`, the one the keyboard's take, each in `Msg::Via`.
pub fn handle<G: Graph>(
    app: &mut App<G>,
    ui: &mut Ui,
    event: Remote,
    permission: bool,
    step: &mut StepFn<G>,
) -> Result<(), BusfactoryError> {
    // What the keyboard set at runtime wins over what the session started with (#474).
    let permission = ui.attach.permission().unwrap_or(permission);
    match event {
        Remote::Connected { client } => {
            let name = client_name(&client);
            // Being connected is not controlling: the slot shows once a call takes it.
            ui.connected.push(name.clone());
            step(
                app,
                Msg::Client {
                    name,
                    event: ClientEvent::Connected,
                },
            )
        }
        Remote::Controls { client } => {
            ui.remote = Some(client_name(&client));
            Ok(())
        }
        Remote::Disconnected { client } => {
            let name = client_name(&client);
            ui.connected.retain(|c| *c != name);
            if ui.remote.as_deref() == Some(name.as_str()) {
                ui.remote = None;
            }
            ui.attach.client_left(&name, Instant::now());
            for note in ui.attach.detach(&name) {
                note_row(app, step, &name, note)?;
            }
            if ui.presented.as_ref().is_some_and(|p| p.client == name) {
                ui.presented = None;
            }
            step(
                app,
                Msg::Client {
                    name,
                    event: ClientEvent::Disconnected,
                },
            )?;
            settle(app, ui, step)
        }
        Remote::Call { client, ask, reply } => {
            let name = client_name(&client);
            // The socket gave up waiting (the loop was busy, an editor open): whatever it asked is
            // dropped rather than done late, so a retry cannot do it twice.
            if reply.is_closed() {
                let why = "a call timed out before the session could take it, so nothing was done"
                    .to_owned();
                return step(
                    app,
                    Msg::Client {
                        name,
                        event: ClientEvent::Refused(why),
                    },
                );
            }
            let cx = Context::read(&app.graph);
            let busy = busy(&cx, ui);
            for note in ui.attach.expire(Instant::now()) {
                note_row(app, step, &name, note)?;
            }
            // While the stop busfactory gave this client is in flight, the client may not start more
            // work through the session: it would be busfactory driving itself (#322).
            let looping = matches!(
                ask,
                Ask::Send { .. }
                    | Ask::Command { .. }
                    | Ask::AttachedRouteRun { .. }
                    | Ask::AttachedJourneyResume { .. }
            )
            .then(|| ui.attach.in_flight(&name).map(|s| s.token.clone()))
            .flatten();
            // A screen command is answered from the session's state, and nothing opens (#471).
            let shown = match &ask {
                Ask::Command { line } => crate::remote_answer::answer(app, &cx, line.trim()),
                _ => None,
            };
            let answer = match &ask {
                _ if looping.is_some() => {
                    let why = format!(
                        "would loop (stop {} is in flight on this attachment)",
                        looping.unwrap_or_default()
                    );
                    step(
                        app,
                        Msg::Client {
                            name: name.clone(),
                            event: ClientEvent::Refused(why.clone()),
                        },
                    )?;
                    Err(why)
                }
                Ask::Attach { .. }
                | Ask::Resume { .. }
                | Ask::NextStop
                | Ask::StopResult { .. }
                | Ask::StopAck { .. }
                | Ask::StopToolCall { .. }
                | Ask::AttachedRouteRun { .. }
                | Ask::AttachedPlan { .. }
                | Ask::AttachedJourneyStatus { .. }
                | Ask::AttachedJourneyCancel { .. }
                | Ask::AttachedJourneyResume { .. }
                | Ask::Present { .. } => {
                    let answer = attached(app, ui, &name, &ask, busy, &cx, step)?;
                    if let Err(why) = &answer {
                        step(
                            app,
                            Msg::Client {
                                name: name.clone(),
                                event: ClientEvent::Refused(why.clone()),
                            },
                        )?;
                    }
                    answer
                }
                _ if shown.is_some() => match shown {
                    Some(Ok(mut out)) => {
                        mask_json(&mut out);
                        let Ask::Command { line } = &ask else {
                            unreachable!("only a command is answered")
                        };
                        let said = format!("answered {}", short(line, 80));
                        note_row(app, step, &name, said)?;
                        Ok(out)
                    }
                    Some(Err(why)) => {
                        step(
                            app,
                            Msg::Client {
                                name: name.clone(),
                                event: ClientEvent::Refused(why.clone()),
                            },
                        )?;
                        Err(why)
                    }
                    None => Err(String::new()),
                },
                Ask::Capabilities {
                    token,
                    base,
                    tools,
                    depot,
                } => {
                    ui.mcp.report(base, tools, *depot);
                    let accepted = token
                        .as_deref()
                        .is_some_and(|t| ui.attach.accepted(&name, t));
                    Ok(ui.mcp.view(&name, accepted))
                }
                Ask::Capability {
                    token,
                    capability,
                    on,
                } => {
                    let answer = if ui.attach.accepted(&name, token) {
                        ui.mcp.change(&name, capability, *on)
                    } else {
                        Err("this client is not accepted: ask the user to accept it at the busfactory keyboard (/attach accept <code>), then ask again".to_owned())
                    };
                    match &answer {
                        Ok(out) if out["changed"] == true => {
                            let what = format!(
                                "{} {capability} for itself",
                                if *on { "allowed" } else { "denied" }
                            );
                            note_row(app, step, &name, what.clone())?;
                            ui.toast = Some((format!("{name} {what}"), Instant::now()));
                        }
                        Ok(_) => {}
                        Err(why) => step(
                            app,
                            Msg::Client {
                                name: name.clone(),
                                event: ClientEvent::Refused(why.clone()),
                            },
                        )?,
                    }
                    answer
                }
                Ask::Tool { request } => {
                    let action = request
                        .get("action")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_owned();
                    match busfactory_core::live_tools::LiveTools::session()
                        .apply(request, Some(&name))
                    {
                        Ok(done) => {
                            if action != "list" {
                                let tool =
                                    request.get("pattern").and_then(Json::as_str).unwrap_or("");
                                let tool = short(tool, 80);
                                note_row(app, step, &name, format!("tool {action} {tool}, added over mcp and held at ask until /tool allow"))?;
                            }
                            Ok(done)
                        }
                        Err(why) => {
                            step(
                                app,
                                Msg::Client {
                                    name: name.clone(),
                                    event: ClientEvent::Refused(why.clone()),
                                },
                            )?;
                            Err(why)
                        }
                    }
                }
                Ask::DepotRegister {
                    ticket,
                    trip,
                    submitter,
                    profile,
                    argv,
                    workspace,
                } => {
                    if let Some(entry) = ui.depot_passengers.get(ticket) {
                        Ok(json!({"accepted": true, "duplicate": true, "entry": entry}))
                    } else if ui.depot_passengers.len() >= DEPOT_PASSENGERS_MAX {
                        let why = format!(
                            "the session tracks at most {DEPOT_PASSENGERS_MAX} depot passengers, so this one was not registered"
                        );
                        step(
                            app,
                            Msg::Client {
                                name: name.clone(),
                                event: ClientEvent::Refused(why.clone()),
                            },
                        )?;
                        Err(why)
                    } else {
                        let entry = json!({
                            "ticket": ticket,
                            "trip": trip,
                            "submitter": submitter,
                            "profile": profile,
                            "argv": argv,
                            "workspace": workspace,
                        });
                        ui.depot_passengers.insert(ticket.clone(), entry.clone());
                        if let (Ok(ticket), Ok(trip)) = (ticket.parse(), trip.parse()) {
                            ui.depot_registered.push(crate::depot_passengers::Entry {
                                passenger: ticket,
                                trip,
                                origin: submitter.clone(),
                                profile: profile.clone(),
                                argv: argv.clone(),
                                workspace: workspace.clone(),
                            });
                        }
                        note_row(
                            app,
                            step,
                            &name,
                            format!("depot: registered ticket {}", short(ticket, 40)),
                        )?;
                        Ok(json!({"accepted": true, "duplicate": false, "entry": entry}))
                    }
                }
                Ask::Status => {
                    let mut out = status(app, ui.remote.as_deref(), &ui.attach);
                    // A send waits only while the lead is at work (#494).
                    if lead(app).1.is_none() {
                        ui.queued.clear();
                    }
                    out["queued"] = Json::Array(ui.queued.clone());
                    out["depot_passengers"] = Json::Array(
                        ui.depot_passengers
                            .values()
                            .map(|e| {
                                let mut row = e.clone();
                                row["tag"] = json!("depot");
                                row
                            })
                            .collect(),
                    );
                    Ok(out)
                }
                Ask::Transcript {
                    shift,
                    limit,
                    since,
                } => transcript(app, shift.as_deref(), *limit, *since),
                _ => match msgs(&ask, &cx, permission, busy) {
                    Ok(msgs) => {
                        let n = msgs.len();
                        let before = app
                            .graph
                            .read_key(SHIFTS_ORDER)
                            .map_or(0, |l| as_list(l).len());
                        for m in msgs {
                            step(
                                app,
                                Msg::Via {
                                    client: name.clone(),
                                    msg: Box::new(m),
                                },
                            )?;
                        }
                        let mut out = json!({"accepted": true, "messages": n});
                        if let Ask::Send { text } = &ask {
                            // The run the prompt belongs to, and where it stands (#494): a run it
                            // started is at once; one for a busy lead is the lead's, waiting its turn.
                            ui.sends += 1;
                            let (runs, busy_lead) = lead(app);
                            let started = runs.get(before..).and_then(<[String]>::last);
                            if busy_lead.is_none() {
                                ui.queued.clear();
                            }
                            let waits = started.is_none() && busy_lead.is_some();
                            let position = if waits { ui.queued.len() + 1 } else { 0 };
                            let run = started.or(runs.first()).cloned();
                            if waits {
                                ui.queued.push(json!({"send": ui.sends, "position": position, "shift": run, "client": name, "text": short(text, 80)}));
                            }
                            out["send"] = json!(ui.sends);
                            out["shift"] = json!(run);
                            out["position"] = json!(position);
                            out["lead_busy"] = json!(busy_lead.is_some());
                        }
                        Ok(out)
                    }
                    Err(why) => {
                        // The refusal is on screen too; the line itself is not repeated.
                        step(
                            app,
                            Msg::Client {
                                name: name.clone(),
                                event: ClientEvent::Refused(why.clone()),
                            },
                        )?;
                        Err(why)
                    }
                },
            };
            // A client that has gone away no longer waits for the answer.
            let _ = reply.send(answer);
            settle(app, ui, step)
        }
    }
}

/// A route run asks about the attachment or hands it a stop (#353). The stop then goes the
/// way a keyboard's `/attach stop` goes: pulled with `next_stop`, answered with `stop_result`.
pub fn route_stop<G: Graph>(
    app: &mut App<G>,
    ui: &mut Ui,
    ask: busfactory_core::attach::Dispatch,
    step: &mut StepFn<G>,
) -> Result<(), BusfactoryError> {
    if let Some(note) = ui.attach.handle(ask, Instant::now()) {
        let client = ui
            .attach
            .attached()
            .map_or_else(|| "attached".to_owned(), |(_, c)| c.to_owned());
        note_row(app, step, &client, note)?;
    }
    settle(app, ui, step)
}

/// Answers the route stops that ended (a result, a deadline, a cancel, a client that left)
/// and logs what ended on its own. The loop calls it on a timer too, so a stop that nobody
/// answers does not hold its route past the deadline.
pub fn settle<G: Graph>(
    app: &mut App<G>,
    ui: &mut Ui,
    step: &mut StepFn<G>,
) -> Result<(), BusfactoryError> {
    let client = ui
        .attach
        .attached()
        .map_or_else(|| "attached".to_owned(), |(_, c)| c.to_owned());
    for note in ui.attach.settle(Instant::now()) {
        note_row(app, step, &client, note)?;
    }
    Ok(())
}

/// Writes `[control]` in the user file and gives back the file's name, for the line that says so.
fn save(
    file: Option<&std::path::Path>,
    entries: impl IntoIterator<Item = (&'static str, toml::Value)>,
) -> Result<String, String> {
    let file = file.ok_or("this session has no config file to save to")?;
    busfactory_core::config::save_control(file, entries).map_err(|e| e.to_string())?;
    Ok(file.display().to_string())
}

/// One line of the session log about an attached session, tagged with the client like every row
/// it causes.
fn note_row<G: Graph>(
    app: &mut App<G>,
    step: &mut StepFn<G>,
    client: &str,
    text: String,
) -> Result<(), BusfactoryError> {
    step(
        app,
        Msg::Client {
            name: client.to_owned(),
            event: ClientEvent::Note(text),
        },
    )
}

/// `text` cut to `max` characters, for a log row.
fn short(text: &str, max: usize) -> String {
    // Escape and bidi characters go before the text is stored, not only before it is drawn.
    let text = busfactory_core::attach::clean(text, usize::MAX, false);
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(max) {
        Some((end, _)) => format!("{}...", &flat[..end]),
        None => flat,
    }
}

/// What a client asks of the attachment (#322): attach, pull a stop, answer one, show a panel.
/// The outer `Err` is the loop's (a failed stop), the inner is the sentence for the client.
fn attached<G: Graph>(
    app: &mut App<G>,
    ui: &mut Ui,
    client: &str,
    ask: &Ask,
    busy: Option<&str>,
    cx: &Context,
    step: &mut StepFn<G>,
) -> Result<Result<Json, String>, BusfactoryError> {
    let now = Instant::now();
    let lead_runs = cx.lead_shift.is_some_and(|lead| {
        app.graph
            .read_key(&shift_key(lead, "status"))
            .and_then(as_str)
            .and_then(busfactory_core::ShiftStatus::parse)
            .is_some_and(busfactory_core::ShiftStatus::is_active)
    });
    // The attached run tools (#531) are the accepted attachment's, on a session that allows it.
    if matches!(
        ask,
        Ask::AttachedRouteRun { .. }
            | Ask::AttachedPlan { .. }
            | Ask::AttachedJourneyStatus { .. }
            | Ask::AttachedJourneyCancel { .. }
            | Ask::AttachedJourneyResume { .. }
    ) {
        if !ui.attach.attach_on() {
            return Ok(Err(
                "this session was not started with --control-attach".to_owned()
            ));
        }
        if !matches!(ask, Ask::AttachedPlan { .. }) {
            if let Err(why) = ui.attach.holds(client) {
                return Ok(Err(why));
            }
        }
    }
    Ok(match ask {
        Ask::AttachedPlan {
            tool,
            target,
            input,
        } => match ui.leadless.as_ref() {
            Some(_) if tool == "attached_route_run" && lead_runs => Err(LEAD_RUNNING.to_owned()),
            None => Err(
                "this session has no route scheduler, so it cannot say what it would start".into(),
            ),
            Some((route, _)) => route
                .attached_plan(tool, target, input)
                .map(|(plan, fingerprint, _)| json!({ "plan": plan, "fingerprint": fingerprint })),
        },
        Ask::AttachedRouteRun {
            name,
            input,
            expect,
        } => {
            note_row(
                app,
                step,
                client,
                format!(
                    "attached ({client}): asked to start the route {}",
                    short(name, 64)
                ),
            )?;
            if !cx.routes.iter().any(|w| w == name) {
                Err(format!(
                    "no route {} (route_list names them)",
                    short(name, 64)
                ))
            } else if !cx.attached_routes.iter().any(|w| w == name) {
                // A stop that runs on busfactory would go to the lead and its account, which this
                // tool does not reach: `route_run` (--allow run) or the keyboard start those.
                Err(format!(
                    "route {} has a stop that is not runtime = \"attached\", so attached_route_run does not start it; nothing was started",
                    short(name, 64)
                ))
            } else {
                // The same command the keyboard's `/route run` sends: with no lead running the
                // route tool takes it (#530). Only a run this start added is its handle, so an
                // older run of the same route is never named, and with a lead running there is none.
                if let Some(expect) = expect.as_deref() {
                    if lead_runs {
                        return Ok(Err(LEAD_RUNNING.to_owned()));
                    }
                    let Some((tool, stop)) = ui.leadless.as_ref() else {
                        return Ok(Err("this session has no route scheduler, so it cannot compare what it would start".to_owned()));
                    };
                    return Ok(tool
                        .attached_run(name, input, expect, stop)
                        .map(|journey| {
                            json!({
                                "state": "starting",
                                "route": name,
                                "journey": journey.to_string(),
                                "note": "watch it with attached_journey_status and pull its stops with next_stop",
                            })
                        }));
                }
                let before = ui
                    .leadless
                    .as_ref()
                    .map_or(0, |(tool, _)| tool.leadless_journeys().len());
                step(
                    app,
                    Msg::Command(Command::Route {
                        name: name.clone(),
                        input: input.clone(),
                    }),
                )?;
                let journey = ui.leadless.as_ref().and_then(|(tool, _)| {
                    tool.leadless_journeys()
                        .get(before..)?
                        .iter()
                        .find(|r| r.route == *name)
                        .map(|r| r.journey.to_string())
                });
                Ok(json!({
                    "state": "starting",
                    "route": name,
                    "journey": journey,
                    "note": "watch it with attached_journey_status and pull its stops with next_stop; journey is null when the lead took the start, and then the lead runs it",
                }))
            }
        }
        Ask::AttachedJourneyStatus { journey } => {
            let journeys: Vec<Json> = ui.leadless.as_ref().map_or_else(Vec::new, |(tool, _)| {
                tool.leadless_journeys()
                    .iter()
                    .filter(|r| journey.as_ref().is_none_or(|want| *want == r.journey.to_string()))
                    .map(|r| json!({"journey": r.journey.to_string(), "route": r.route, "state": r.state, "journal": ui.journal_of(r)}))
                    .collect()
            });
            match (journey, journeys.is_empty()) {
                (Some(journey), true) => Err(format!("no journey {}", short(journey, 64))),
                _ => Ok(json!({
                    "journeys": journeys,
                    "queue": ui.attach.queue(),
                    "tree": ui.attach.tree(None),
                    "attached_sessions": ui.attach.status()["sessions"],
                    "pool": ui.attach.status()["pool"],
                })),
            }
        }
        Ask::AttachedJourneyCancel { journey } => {
            let found = ui.leadless.as_ref().and_then(|(tool, _)| {
                let id = tool
                    .leadless_journeys()
                    .into_iter()
                    .find(|r| r.journey.to_string() == *journey)?
                    .journey;
                Some(tool.cancel_journey(id))
            });
            match found {
                None => Err(format!("no journey {}", short(journey, 64))),
                Some(false) => Err(format!(
                    "journey {} is not running, so there is nothing to cancel",
                    short(journey, 64)
                )),
                Some(true) => {
                    note_row(
                        app,
                        step,
                        client,
                        format!(
                            "attached ({client}): cancelled journey {}",
                            short(journey, 64)
                        ),
                    )?;
                    Ok(json!({"journey": journey, "state": "cancelling", "final": true}))
                }
            }
        }
        Ask::AttachedJourneyResume {
            journey_id,
            reconcile,
            expect,
        } => {
            let Some((tool, stop)) = ui.leadless.as_ref() else {
                return Ok(Err(
                    "this session has no route scheduler, so a journey cannot be resumed".into(),
                ));
            };
            let journal: uuid::Uuid =
                match journey_id.parse() {
                    Ok(j) => j,
                    Err(_) => return Ok(Err(
                        "journey_id is the journal id (a uuid) the status answer shows as journal"
                            .into(),
                    )),
                };
            match tool.resume_without_lead(journal, reconcile, stop, expect.as_deref()) {
                Ok(journey) => {
                    note_row(
                        app,
                        step,
                        client,
                        format!(
                            "attached ({client}): resumed journal {journal} as journey {journey}"
                        ),
                    )?;
                    Ok(
                        json!({"journey": journey.to_string(), "state": "running", "journal": journal.to_string()}),
                    )
                }
                Err(why) => Err(why),
            }
        }
        Ask::Attach {
            claim,
            label,
            lineage,
            pid,
            cwd,
            requires,
            model,
            capacity,
        } => {
            match ui.attach.request_attach(
                client,
                label.as_deref(),
                lineage,
                (*pid, cwd.as_deref(), model.as_deref(), *capacity),
                requires,
                claim.as_deref(),
                now,
            ) {
                Ok(mut out) => {
                    if let Some(banner) = ui.attach.banner() {
                        note_row(app, step, client, banner)?;
                    }
                    // The code is for the user's screen: the driver is not given it.
                    if let Some(o) = out.as_object_mut() {
                        o.remove("code");
                    }
                    Ok(out)
                }
                Err(why) => Err(why),
            }
        }
        Ask::NextStop => {
            match ui.attach.next_stop(client, now) {
                Ok(out) => {
                    if let Some(token) = out["interrupt"]["token"].as_str() {
                        note_row(
                            app,
                            step,
                            client,
                            format!(
                                "attached ({client}): stop {} interrupt shown to the session",
                                short(token, 40)
                            ),
                        )?;
                    }
                    if let Some(token) = out["stop"]["token"].as_str() {
                        note_row(app, step, client, format!("attached ({client}): stop {token} delivered, waiting for its result"))?;
                    }
                    Ok(out)
                }
                Err(why) => Err(why),
            }
        }
        Ask::StopResult {
            token,
            status,
            summary,
            usage,
        } => {
            ui.attach.report_usage(client, token, usage, now).ok();
            let result = ui.attach.stop_result(client, token, status, summary, now);
            match result {
                Ok(out) => {
                    let line = format!(
                        "attached ({client}): stop {} {}: {}",
                        out["token"].as_str().unwrap_or(""),
                        out["state"].as_str().unwrap_or(""),
                        short(summary, 200)
                    );
                    note_row(app, step, client, line)?;
                    Ok(out)
                }
                Err(why) => Err(why),
            }
        }
        Ask::StopAck { token, usage } => match ui.attach.stop_ack(client, token, now) {
            Ok(out) => {
                if out["interrupt"] != true {
                    ui.attach.report_usage(client, token, usage, now).ok();
                }
                let what = if out["interrupt"] == true {
                    "interrupt shown to the session"
                } else {
                    "started"
                };
                note_row(
                    app,
                    step,
                    client,
                    format!("attached ({client}): stop {} {what}", short(token, 40)),
                )?;
                Ok(out)
            }
            Err(why) => Err(why),
        },
        Ask::StopToolCall { token, name } => match ui.attach.tool_call(client, token, name, now) {
            Ok(out) => {
                if out["interrupt"] == true {
                    note_row(
                        app,
                        step,
                        client,
                        format!(
                            "attached ({client}): stop {} interrupt shown to the session",
                            short(token, 40)
                        ),
                    )?;
                }
                Ok(out)
            }
            Err(why) => Err(why),
        },
        Ask::Present {
            flow,
            claim,
            title,
            message,
            columns,
            rows,
        } => {
            // A first request opens the pop-up, which does not wait for an empty prompt line
            // and leaves what is on it as it was.
            let cx = Context::read(&app.graph);
            let busy = if ui.attach.presenting(client) || !ui.attach.waiting_allowed() {
                busy
            } else {
                busy_screen(&cx, ui)
            };
            if let Some(busy) = busy {
                return Ok(Err(format!(
                    "busy, try later: {busy}, and a panel never opens over that"
                )));
            }
            match ui
                .attach
                .present(client, title, message, columns, rows, claim.as_deref(), now)
            {
                Ok(Shown::Now(panel)) => {
                    if let Some(flow) = flow {
                        ui.open_flow(flow, Some(client.to_owned()));
                    }
                    note_row(
                        app,
                        step,
                        client,
                        format!("showed a panel: {}", short(&panel.title, 60)),
                    )?;
                    ui.presented = Some(panel);
                    let mut out = json!({"status": "shown"});
                    if let Some(token) = ui.attach.take_token(client) {
                        out["client_token"] = json!(token);
                    }
                    Ok(out)
                }
                Ok(Shown::Pending { claim, .. }) => {
                    ui.pending_flow = flow.clone().map(|f| (client.to_owned(), f));
                    if let Some(banner) = ui.attach.banner() {
                        note_row(app, step, client, banner)?;
                    }
                    let mut out = json!({"status": "pending"});
                    if let Some(claim) = claim {
                        out["claim"] = json!(claim);
                    }
                    Ok(out)
                }
                Err(why) => Err(why),
            }
        }
        Ask::Resume { token } => {
            let out = ui.attach.resume(client, token, now);
            if out.is_ok() {
                note_row(
                    app,
                    step,
                    client,
                    format!("{client} is known again, not asked"),
                )?;
            }
            out
        }
        _ => Err("not an attachment call".into()),
    })
}

/// A line the keyboard typed that is the attachment's, not the prompt's: `/attach accept <code>`,
/// `deny`, `stop <text>`, `cancel` and `status`. `None` is any other line. A client has no way
/// to send this: `session_command` goes through the parser, which has no such command, and the
/// code a request is given is only on the screen.
pub fn keyboard<G: Graph>(
    line: &str,
    app: &mut App<G>,
    ui: &mut Ui,
    now: Instant,
    step: &mut StepFn<G>,
) -> Option<Result<String, String>> {
    // `/mcp ...` (#476): what clients may do. The session holds the policy, so a change is a line in
    // the log and `busfactory mcp` learns of it on its next ask.
    if let Some(args) = line
        .trim()
        .strip_prefix("/mcp")
        .filter(|r| r.is_empty() || r.starts_with(char::is_whitespace))
    {
        let said = match commands::parse_mcp(args) {
            Ok(McpCmd::Status) => return Some(Ok(ui.mcp.status())),
            Ok(McpCmd::Save) => {
                let caps = ui.mcp.saved();
                let named = caps.join(", ");
                save(ui.config_file.as_deref(), [("mcp_allow", caps.into())])
                    .map(|file| format!("saved mcp_allow = [{named}] to {file}"))
            }
            Ok(cmd @ (McpCmd::Lock | McpCmd::Unlock)) => {
                let lock = cmd == McpCmd::Lock;
                ui.mcp.lock(lock);
                Ok(format!(
                    "the session is {}",
                    if lock {
                        "locked: no client can change capabilities until /mcp unlock"
                    } else {
                        "unlocked"
                    }
                ))
            }
            Ok(McpCmd::Allow { cap, client }) => ui.mcp.keyboard(true, &cap, client.as_deref()),
            Ok(McpCmd::Deny { cap, client }) => ui.mcp.keyboard(false, &cap, client.as_deref()),
            Err(why) => Err(why),
        };
        if let Ok(said) = &said {
            let _ = note_row(app, step, "keyboard", said.clone());
        }
        return Some(said);
    }
    let rest = line.trim().strip_prefix("/attach")?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let (word, arg) = rest
        .trim()
        .split_once(char::is_whitespace)
        .map_or((rest.trim(), ""), |(w, a)| (w, a.trim()));
    let who = ui.attach.attached().map(|(_, c)| c.to_owned());
    let row = |app: &mut App<G>, step: &mut StepFn<G>, who: Option<&str>, text: String| {
        who.map_or(Ok(()), |c| note_row(app, step, c, text))
    };
    let out = match word {
        "accept" => match ui.attach.accept(arg, now) {
            Ok(Accepted::Attached { id, client }) => {
                let _ = note_row(
                    app,
                    step,
                    &client,
                    format!("attached as {id}, accepted at the keyboard"),
                );
                Ok(format!("{client} attached as {id}"))
            }
            Ok(Accepted::Present(panel)) => {
                let client = panel.client.clone();
                ui.presented = Some(panel);
                if let Some((_, flow)) = ui.pending_flow.take().filter(|(c, _)| *c == client) {
                    ui.open_flow(&flow, Some(client.clone()));
                }
                let _ = note_row(
                    app,
                    step,
                    &client,
                    "panels allowed at the keyboard, showing the first one".into(),
                );
                Ok(format!("showing a panel from {client}; Esc closes it"))
            }
            Ok(Accepted::Left { client }) => {
                let _ = note_row(
                    app,
                    step,
                    &client,
                    "accepted at the keyboard after it left, it attaches or shows when it asks again"
                        .into(),
                );
                Ok(format!("{client} is accepted, it left and is answered when it asks again"))
            }
            Err(why) => Err(why),
        },
        "deny" => {
            if ui.attach.deny() {
                Ok("refused, nothing changed".into())
            } else {
                Err("nothing is waiting".into())
            }
        }
        "stop" if arg.is_empty() => Err("/attach stop <what the session should do>".into()),
        "stop" => ui
            .attach
            .dispatch(None, "stop", arg, busfactory_core::attach::STOP_WITHIN, now)
            .map(|token| {
                let _ = row(
                    app,
                    step,
                    who.as_deref(),
                    format!(
                        "attached ({}): stop {token} queued",
                        who.as_deref().unwrap_or("")
                    ),
                );
                format!("stop {token} queued; the session takes it with next_stop")
            }),
        "cancel" => ui.attach.cancel(now).inspect(|said| {
            let _ = row(app, step, who.as_deref(), said.clone());
        }),
        "status" => Ok(ui.attach.status().to_string()),
        "tree" => Ok(ui.attach.tree_lines().join("\n")),
        "control" => {
            let (flag, state) = arg.split_once(char::is_whitespace).map_or((arg, ""), |(f, s)| (f, s.trim()));
            match (flag, state) {
                ("save", "") => {
                    let switches = [
                        ("present", ui.attach.present_on()),
                        ("attach", ui.attach.attach_on()),
                        ("permission", ui.attach.permission().unwrap_or(false)),
                    ];
                    let named = switches
                        .map(|(name, on)| format!("{name} {}", if on { "on" } else { "off" }))
                        .join(", ");
                    save(ui.config_file.as_deref(), switches.map(|(name, on)| (name, on.into())))
                        .map(|file| format!("saved control {named} to {file}"))
                        .inspect(|said| {
                            let _ = note_row(app, step, "keyboard", said.clone());
                        })
                }
                (_, "on") if cfg!(not(unix)) => Err("/attach control: this needs the control socket, which this platform does not have".into()),
                (_, "on" | "off") => ui.attach.set_flag(flag, state == "on").inspect(|said| {
                    let _ = note_row(app, step, "keyboard", said.clone());
                }),
                _ => Err("/attach control <attach|present|permission> <on|off>, or save".into()),
            }
        }
        "popup" if matches!(arg, "on" | "off") => {
            ui.attach.set_popup(arg == "on");
            Ok(format!("accept pop-up {arg}"))
        }
        "popup" => Err("/attach popup <on|off>".into()),
        "list" => Ok(ui.attach.list(ui.remote.as_deref(), &ui.connected)),
        "revoke" => ui.attach.revoke(arg).map(|notes| {
            for note in notes {
                let _ = note_row(app, step, arg, note);
            }
            // The socket is told to close it, so it no longer counts as connected or as the controller.
            ui.connected.retain(|c| c != arg);
            if ui.remote.as_deref() == Some(arg) {
                ui.remote = None;
            }
            if ui.presented.as_ref().is_some_and(|p| p.client == arg) {
                ui.presented = None;
            }
            format!("{arg} revoked")
        }),
        _ => Err("/attach: accept <code>, deny, stop <text>, cancel, status, control <flag> <on|off>, popup <on|off>, list or revoke <client>".into()),
    };
    for note in ui.attach.settle(now) {
        let _ = row(app, step, who.as_deref(), note);
    }
    Some(out)
}
