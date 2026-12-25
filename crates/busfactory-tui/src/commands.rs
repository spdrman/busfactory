//! The command registry (05 section 4): one table that the slash line, the palette, the card menu,
//! the completion popup and the help text all read. A command is declared once, here, with the
//! surfaces it shows up on and what it does; nothing else in the crate names a command.
//!
//! `run` writes into the same `Out` the key handling fills, so a slash line, a palette row and a
//! menu item are three ways into one function and cannot drift apart.

use busfactory_core::route::{valid_name, SaveError};
use busfactory_core::{
    AccountName, DriverName, Command, Isolation, ModelTarget, Msg, Pane, ShiftId, ShiftStatus,
    RecordedRunsQuery, Screen, SessionsQuery, UiIntent, RouteFile,
};

use crate::input::{Clip, Out};
use crate::prompt::Sent;

/// What a command takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// No target.
    Global,
    /// Takes an optional `@target` first.
    Run,
    /// Opens or acts on a screen.
    Screen,
}

/// What has to be true right now for a command to be offered and accepted (a bit set).
pub const LEAD: u8 = 1;
pub const RUNS: u8 = 2;
pub const ACCOUNTS: u8 = 4;
/// A route with the command's own name exists (the `/fix` family).
pub const ROUTES: u8 = 8;
pub const MCP: u8 = 16;
/// The resolved run is `Failed` or `Partial`.
pub const RETRYABLE: u8 = 32;
/// The resolved run has finished.
pub const FINISHED: u8 = 64;

/// Where a command is listed: a 1-based position on that surface, 0 for not listed. The three
/// numbers vary together per command, which is why they are one struct.
#[derive(Clone, Copy, Debug)]
pub struct Surfaces {
    pub slash: u8,
    pub palette: u8,
    pub menu: u8,
}

/// How a command was reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Via {
    Slash,
    Palette,
    Menu,
}

/// The session as far as commands care, read from the graph by `Context::env`.
#[derive(Clone, Copy, Debug)]
pub struct Env<'a> {
    pub drivers: &'a [String],
    pub routes: &'a [String],
    pub lead: Option<ShiftId>,
    /// The selected card, when the cards pane has focus.
    pub focused: Option<ShiftId>,
    /// Every run, oldest first, with its driver.
    pub runs: &'a [(ShiftId, String)],
    /// Where each run stands.
    pub states: &'a [(ShiftId, ShiftStatus)],
    /// The graph does not tell the dashboard about these two yet, so `Context::env` says yes.
    pub accounts: bool,
    pub mcp: bool,
    /// The accounts there are, for `/logout`.
    pub account_names: &'a [String],
    /// The routes whose every stop runs on the attached session (#529): they need no lead and
    /// no account to start.
    pub attached_routes: &'a [String],
}

impl<'a> Env<'a> {
    /// No session at all: only the drivers and routes given.
    #[cfg(test)]
    pub fn bare(drivers: &'a [String], routes: &'a [String]) -> Self {
        Self {
            drivers,
            routes,
            lead: None,
            focused: None,
            runs: &[],
            states: &[],
            accounts: true,
            mcp: true,
            account_names: &[],
            attached_routes: &[],
        }
    }
}

/// One call of a command.
pub struct Call<'a> {
    pub name: &'static str,
    pub via: Via,
    /// The slash line, trimmed.
    pub line: &'a str,
    /// What follows the command word (and the `@target`, for a `Run` command).
    pub args: &'a str,
    /// Set for a `Shift` command, and by the menu for the run it was opened on.
    pub target: Option<ModelTarget>,
    pub env: &'a Env<'a>,
}

pub struct Spec {
    pub name: &'static str,
    /// The argument hint the popup shows.
    pub args: &'static str,
    /// One line for `/help`.
    pub help: &'static str,
    /// Whether the command asks before it acts, in words, for the table in the docs. Empty is no.
    pub asks: &'static str,
    /// The palette row's or the menu item's label.
    pub label: &'static str,
    /// The palette row's hint: the key or the slash form.
    pub hint: &'static str,
    pub scope: Scope,
    pub needs: u8,
    pub surfaces: Surfaces,
    pub run: fn(&Call, &mut Out) -> Result<(), String>,
}

const fn at(slash: u8, palette: u8, menu: u8) -> Surfaces {
    Surfaces {
        slash,
        palette,
        menu,
    }
}

fn need(c: &Call, what: &str) -> Result<(), String> {
    Err(format!("/{} needs {what}", c.name))
}

fn menu_shift(c: &Call) -> Option<ShiftId> {
    match c.target {
        Some(ModelTarget::Run(r)) => Some(r),
        _ => None,
    }
}

/// The run a `Shift` command acts on. The seats have no shift, so a command that needs one says so.
fn shift_of(c: &Call) -> Result<ShiftId, String> {
    match c.target {
        Some(ModelTarget::Run(run)) => Ok(run),
        Some(ModelTarget::Lead) => c.env.lead.ok_or_else(|| "no lead is running".to_owned()),
        Some(ModelTarget::Instructor | ModelTarget::Navigator) => {
            Err(format!("/{} takes a shift, not a seat", c.name))
        }
        None => Err(format!("/{} needs a shift", c.name)),
    }
}

fn prompt_line(c: &Call, out: &mut Out) -> Result<(), String> {
    out.msgs.push(Msg::SubmitPrompt {
        text: c.line.to_owned(),
    });
    Ok(())
}

fn command(out: &mut Out, c: Command) -> Result<(), String> {
    out.msgs.push(Msg::Command(c));
    Ok(())
}

/// Every command, once. The positions in `surfaces` fix the order on each surface.
pub const REGISTRY: &[Spec] = &[
    Spec {
        name: "fork",
        args: "<task>",
        help: "fork the lead with a new task",
        asks: "",
        label: "Fork",
        hint: "",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(1, 0, 3),
        run: |c, out| match (c.via, menu_shift(c)) {
            (Via::Menu, Some(run)) => command(
                out,
                Command::Fork { prompt: format!("continue the work of run {run}"), parent: Some(run), run: None },
            ),
            _ => prompt_line(c, out),
        },
    },
    Spec {
        name: "assign_driver",
        args: "<driver> <assignment>",
        help: "start a background shift of a driver",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(2, 0, 0),
        run: |c, out| match c.args.split_once(char::is_whitespace) {
            Some((driver, task)) if !task.trim().is_empty() => match driver.parse::<DriverName>() {
                Ok(driver) if c.env.drivers.iter().any(|a| a == driver.as_str()) => command(
                    out,
                    Command::AssignDriver {
                        driver,
                        prompt: task.trim().to_owned(),
                        background: true,
                        isolation: Isolation::None,
                        parent: None,
                        run: None,
                        model: None,
                        account: None,
                    },
                ),
                _ => Err(format!("/assign: no driver named {driver}")),
            },
            _ => need(c, "a driver and a task"),
        },
    },
    Spec {
        name: "compact",
        args: "",
        help: "compact the lead's context",
        asks: "",
        label: "compact the lead",
        hint: "/compact",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(3, 9, 0),
        run: |c, out| match c.via {
            Via::Palette => {
                out.msgs.push(Msg::Command(Command::CloseModal));
                if let Some(run) = c.env.lead {
                    out.msgs.push(Msg::Command(Command::Compact { run }));
                }
                Ok(())
            }
            _ => prompt_line(c, out),
        },
    },
    Spec {
        name: "clear",
        args: "",
        help: "clear the session log (asks first)",
        asks: "yes, before it clears",
        label: "clear the session log",
        hint: "/clear",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(4, 7, 0),
        run: |_, out| command(out, Command::OpenScreen(Screen::ConfirmClear)),
    },
    Spec {
        name: "transfer",
        args: "",
        help: "write a transfer",
        asks: "",
        label: "write a transfer",
        hint: "/transfer",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(5, 6, 0),
        run: |c, out| {
            if c.via == Via::Palette {
                out.msgs.push(Msg::Command(Command::CloseModal));
            }
            command(out, Command::CreateTransfer { outcome: None })
        },
    },
    Spec {
        name: "logbook",
        args: "<section> <text>",
        help: "add text to a logbook section",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(6, 0, 0),
        run: |c, out| match c.args.split_once(char::is_whitespace) {
            Some((section, text)) if !text.trim().is_empty() => {
                command(out, Command::LogbookUpdate { section: section.to_owned(), text: text.trim().to_owned() })
            }
            _ => need(c, "a section and text"),
        },
    },
    Spec {
        name: "model",
        args: "[@target] [ref]",
        help: "pick a model from the connected accounts, or set one by name",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Run,
        needs: 0,
        surfaces: at(7, 0, 0),
        run: |c, out| {
            let target = c.target.unwrap_or(ModelTarget::Lead);
            if c.args.is_empty() {
                return command(out, Command::OpenScreen(Screen::Models(target)));
            }
            command(out, Command::SetModel { target, model: c.args.to_owned() })
        },
    },
    Spec {
        name: "instructor",
        args: "<ref|off>",
        help: "change the instructor's model, or turn it off",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(8, 0, 0),
        run: |c, out| {
            if c.args.is_empty() {
                return need(c, "a model or off");
            }
            command(out, Command::SetModel { target: ModelTarget::Instructor, model: c.args.to_owned() })
        },
    },
    Spec {
        name: "navigator",
        args: "<ref|off>",
        help: "change the navigator's model, or turn it off",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(9, 0, 0),
        run: |c, out| {
            if c.args.is_empty() {
                return need(c, "a model or off");
            }
            command(out, Command::SetModel { target: ModelTarget::Navigator, model: c.args.to_owned() })
        },
    },
    Spec {
        name: "route",
        args: "new [--write] <goal> | edit <name> <change> | list | show <name> | save <name> [--user] [--force] | run <name> <input>",
        help: "draft (new, edit), list, show, save and run routes (/route <name> <input> runs one too)",
        asks: "`new --write` and `edit` ask in the permission modal before each save",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(10, 0, 0),
        run: route,
    },
    Spec {
        name: "runs",
        args: "[inspect <run> [<node>] | replay <run>]",
        help: "recorded runs of an external CLI: the list, one run's graph and timeline, a node's inspector, the offline replay",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(31, 0, 0),
        run: recorded,
    },
    Spec {
        name: "sessions",
        args: "",
        help: "the Claude Code sessions open in other terminals (read-only)",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(32, 0, 0),
        run: sessions,
    },
    Spec {
        name: "tap",
        args: "<session>",
        help: "watch one open Claude Code session: its graph, timeline and plan; no control in this phase",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(33, 0, 0),
        run: tap_in,
    },
    Spec {
        name: "tool",
        args: "add|list|remove|allow <tool>",
        help: "add, list, remove or allow a CLI tool such as tea for the next runs, no restart",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(35, 0, 0),
        run: |c, out| {
            let said = busfactory_core::live_tools::LiveTools::session().run_line(c.args, None)?;
            out.msgs.push(Msg::Said { text: format!("tool: {said}") });
            Ok(())
        },
    },
    Spec {
        name: "depot",
        args: "",
        help: "the depot fleet: buses, seat reservations and the boarding queue",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(34, 0, 0),
        run: |c, out| match c.args.is_empty() {
            true => command(out, Command::OpenScreen(Screen::Depot)),
            false => Err(format!("/{} takes no argument", c.name)),
        },
    },
    Spec {
        name: "telemetry",
        args: "",
        help: "net-new files and dirs per host: retain, dry run, delete",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(37, 0, 0),
        run: |c, out| match c.args.is_empty() {
            true => command(out, Command::OpenScreen(Screen::Telemetry)),
            false => Err(format!("/{} takes no argument", c.name)),
        },
    },
    Spec {
        name: "mcp",
        args: "allow <cap> [client] | deny <cap> [client] | status | save | lock | unlock",
        help: "what MCP clients may do, at the keyboard only (a client cannot send it)",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(36, 0, 0),
        // The keyboard's line is taken before it gets here (`remote::keyboard`); a line that
        // arrives through `send` is only checked, and a client's is refused by `remote::checked`.
        run: |c, _| parse_mcp(c.args).map(|_| ()),
    },
    Spec {
        name: "drivers",
        args: "",
        help: "the agents screen",
        asks: "",
        label: "drivers screen",
        hint: "A",
        scope: Scope::Screen,
        needs: 0,
        surfaces: at(11, 1, 0),
        run: |_, out| command(out, Command::OpenScreen(Screen::Drivers)),
    },
    Spec {
        name: "accounts",
        args: "",
        help: "the accounts screen",
        asks: "",
        label: "accounts screen",
        hint: "K",
        scope: Scope::Screen,
        needs: 0,
        surfaces: at(12, 2, 0),
        run: |_, out| command(out, Command::OpenScreen(Screen::Accounts)),
    },
    Spec {
        name: "login",
        args: "[provider]",
        help: "add an account: pick a provider, name it, type the key",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Screen,
        needs: 0,
        surfaces: at(26, 0, 0),
        run: |c, out| match c.args.split_whitespace().collect::<Vec<_>>()[..] {
            [] => command(out, Command::OpenScreen(Screen::Providers)),
            // Anything after the provider could be a key, and a key typed on a line is in the
            // scrollback and the history. It is refused, and the line says where the key goes.
            [provider, _, ..] => Err(format!("/login {provider} [redacted]: type the key in the masked field after the name, never on the line")),
            [provider] if busfactory_provider::presets::preset(provider).is_some() => {
                out.login = Some(provider.to_owned());
                Ok(())
            }
            [provider] => Err(format!("/login: no provider named {provider} (/login lists them)")),
        },
    },
    Spec {
        name: "logout",
        args: "<account>",
        help: "remove an account and its key (asks first)",
        asks: "yes, before it removes the key",
        label: "",
        hint: "",
        scope: Scope::Screen,
        needs: ACCOUNTS,
        surfaces: at(27, 0, 0),
        run: |c, out| match c.env.account_names.iter().find(|a| a.as_str() == c.args) {
            Some(account) => command(out, Command::OpenScreen(Screen::ConfirmLogout(AccountName(account.as_str().into())))),
            None if c.args.is_empty() => need(c, "an account"),
            None => Err(format!("/logout: no account named {}", c.args)),
        },
    },
    Spec {
        name: "help",
        args: "",
        help: "the key map (type / to list the commands)",
        asks: "",
        label: "help: the key map",
        hint: "?",
        scope: Scope::Screen,
        needs: 0,
        surfaces: at(13, 3, 0),
        run: |_, out| command(out, Command::OpenHelp),
    },
    Spec {
        name: "fix",
        args: "<input>",
        help: "shorthand for /route fix",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: ROUTES | LEAD,
        surfaces: at(14, 0, 0),
        run: shorthand,
    },
    Spec {
        name: "build",
        args: "<input>",
        help: "shorthand for /route build",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: ROUTES | LEAD,
        surfaces: at(15, 0, 0),
        run: shorthand,
    },
    Spec {
        name: "review",
        args: "<input>",
        help: "shorthand for /route review",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: ROUTES | LEAD,
        surfaces: at(16, 0, 0),
        run: shorthand,
    },
    Spec {
        name: "explore",
        args: "<input>",
        help: "shorthand for /route explore",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: ROUTES | LEAD,
        surfaces: at(17, 0, 0),
        run: shorthand,
    },
    Spec {
        name: "lead",
        args: "",
        help: "open the lead's transcript",
        asks: "",
        label: "lead transcript",
        hint: "t",
        scope: Scope::Screen,
        needs: 0,
        surfaces: at(0, 4, 0),
        run: |c, out| match c.env.lead {
            Some(run) => command(out, Command::OpenTranscript(run)),
            None => command(out, Command::CloseModal),
        },
    },
    Spec {
        name: "permission",
        args: "",
        help: "jump to the oldest permission prompt",
        asks: "",
        label: "oldest permission prompt",
        hint: "p",
        scope: Scope::Screen,
        needs: 0,
        surfaces: at(0, 5, 0),
        run: |_, out| {
            out.msgs.push(Msg::Ui(UiIntent::ShowPermission));
            Ok(())
        },
    },
    Spec {
        name: "rail",
        args: "",
        help: "focus the instructor rail",
        asks: "",
        label: "instructor rail",
        hint: "a",
        scope: Scope::Screen,
        needs: 0,
        surfaces: at(0, 8, 0),
        run: |_, out| {
            out.msgs.extend([
                Msg::Command(Command::CloseModal),
                Msg::Ui(UiIntent::Focus(Pane::Instructor)),
                Msg::Ui(UiIntent::ToggleRail),
            ]);
            Ok(())
        },
    },
    Spec {
        name: "quit",
        args: "",
        help: "quit",
        asks: "",
        label: "quit",
        hint: "q",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(28, 10, 0),
        run: quit,
    },
    Spec {
        name: "exit",
        args: "",
        help: "quit (same as /quit)",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(29, 0, 0),
        run: quit,
    },
    Spec {
        name: "q",
        args: "",
        help: "quit (same as /quit)",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Global,
        needs: 0,
        surfaces: at(30, 0, 0),
        run: quit,
    },
    Spec {
        name: "open",
        args: "",
        help: "open the run's transcript",
        asks: "",
        label: "Open transcript",
        hint: "",
        scope: Scope::Run,
        needs: RUNS,
        surfaces: at(0, 0, 1),
        run: |c, out| menu_shift(c).map_or(Ok(()), |run| command(out, Command::OpenTranscript(run))),
    },
    Spec {
        name: "cancel",
        args: "[@target]",
        help: "cancel the shift (asks first on the lead)",
        asks: "on the lead, yes",
        label: "Cancel",
        hint: "",
        scope: Scope::Run,
        needs: RUNS,
        surfaces: at(21, 0, 2),
        run: |c, out| {
            let run = shift_of(c)?;
            // Typed against the lead, it asks first; on a driver, or from the menu, it does not.
            if c.via == Via::Slash && c.env.lead == Some(run) {
                return command(out, Command::OpenScreen(Screen::ConfirmCancel(run)));
            }
            command(out, Command::Cancel { run })
        },
    },
    Spec {
        name: "resume",
        args: "[@target] [text]",
        help: "resume a finished shift with a message",
        asks: "",
        label: "Resume",
        hint: "",
        scope: Scope::Run,
        needs: RUNS | FINISHED,
        surfaces: at(24, 0, 4),
        run: |c, out| {
            let run = shift_of(c)?;
            let message = if c.args.is_empty() { "continue".to_owned() } else { c.args.to_owned() };
            command(out, Command::Resume { run, message, parent: None })
        },
    },
    Spec {
        name: "copy_id",
        args: "",
        help: "copy the run's id",
        asks: "",
        label: "Copy id",
        hint: "",
        scope: Scope::Run,
        needs: RUNS,
        surfaces: at(0, 0, 5),
        run: |c, out| {
            out.copy = menu_shift(c).map(|run| Clip::Text(run.to_string()));
            Ok(())
        },
    },
    Spec {
        name: "copy_result",
        args: "",
        help: "copy the run's result",
        asks: "",
        label: "Copy result",
        hint: "",
        scope: Scope::Run,
        needs: RUNS,
        surfaces: at(0, 0, 6),
        run: |c, out| {
            out.copy = menu_shift(c).map(Clip::Result);
            Ok(())
        },
    },
    Spec {
        name: "status",
        args: "[@target]",
        help: "a run's numbers, or a seat's (@instructor, @navigator)",
        asks: "",
        label: "Status",
        hint: "",
        scope: Scope::Run,
        needs: RUNS,
        surfaces: at(18, 0, 7),
        run: |c, out| open_status(c, c.target, out),
    },
    Spec {
        name: "cost",
        args: "[@target]",
        help: "the session's cost per run, or one target's status",
        asks: "",
        label: "Cost",
        hint: "",
        // Not `Run`: with no `@target` it is the session table, not the focused card.
        scope: Scope::Global,
        needs: RUNS,
        surfaces: at(19, 0, 8),
        run: |c, out| {
            if c.via == Via::Slash && c.args.starts_with('@') && !c.args.starts_with("@driver-") {
                let (target, _) = parse_target(c.args, c.env)?;
                return open_status(c, Some(target), out);
            }
            command(out, Command::OpenScreen(Screen::Cost))
        },
    },
    Spec {
        name: "log",
        args: "[@target]",
        help: "open the run's transcript",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Run,
        needs: RUNS,
        surfaces: at(20, 0, 0),
        run: |c, out| command(out, Command::OpenTranscript(shift_of(c)?)),
    },
    Spec {
        name: "retry",
        args: "[@target]",
        help: "retry a failed or partial shift",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Run,
        needs: RUNS | RETRYABLE,
        surfaces: at(22, 0, 0),
        run: |c, out| command(out, Command::Retry { run: shift_of(c)? }),
    },
    Spec {
        name: "message",
        args: "@target <text>",
        help: "send a message to a shift",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Run,
        needs: RUNS,
        surfaces: at(23, 0, 0),
        run: |c, out| {
            if c.args.is_empty() {
                return need(c, "a message");
            }
            command(out, Command::SendMessage { run: shift_of(c)?, text: c.args.to_owned() })
        },
    },
    Spec {
        name: "background",
        args: "[@target]",
        help: "move the shift's wait to the background",
        asks: "",
        label: "",
        hint: "",
        scope: Scope::Run,
        needs: RUNS,
        surfaces: at(25, 0, 0),
        run: |c, out| command(out, Command::Background { run: shift_of(c)? }),
    },
];

/// `/status` and `/cost @t`: the modal of a shift or of a seat.
fn open_status(c: &Call, target: Option<ModelTarget>, out: &mut Out) -> Result<(), String> {
    let screen = match target {
        Some(ModelTarget::Instructor) => Screen::InstructorStatus,
        Some(ModelTarget::Navigator) => Screen::NavigatorStatus,
        _ => Screen::ShiftStatus(shift_of(&Call { target, ..*c })?),
    };
    command(out, Command::OpenScreen(screen))
}

/// `/route` and its subcommands. A first word that is not one of them is the name of a
/// route to run, so `/route review <input>` keeps working (a route called `list`,
/// `show`, `save` or `run` is reached as `/route run list <input>`).
fn route(c: &Call, out: &mut Out) -> Result<(), String> {
    let (sub, rest) = c
        .args
        .split_once(char::is_whitespace)
        .map_or((c.args, ""), |(w, r)| (w, r.trim()));
    let run = |args: &str, out: &mut Out| {
        let (name, input) = args
            .split_once(char::is_whitespace)
            .map_or((args, ""), |(n, i)| (n, i.trim()));
        if name.is_empty() {
            return need(c, "a route name");
        }
        // Every stop of it is the attached session's work, so there is no lead to wait for and no
        // account to ask for. Whether a session is attached is the run host's refusal to make.
        if c.env.lacking(c.name, LEAD, None).is_none()
            || c.env.attached_routes.iter().any(|w| w == name)
        {
            return command(
                out,
                Command::Route {
                    name: name.to_owned(),
                    input: input.to_owned(),
                },
            );
        }
        // A session with no run yet has no lead, because the first prompt starts it. A route
        // is a fine first prompt: the launcher opens the lead with the `route` call. A lead
        // that has finished is not started again.
        if !c.env.runs.is_empty() {
            return Err(format!("/{} is not available: no lead is running", c.name));
        }
        // A fresh install only has the built-in fake, which stands in until a real account is added.
        if c.env.account_names.iter().all(|a| a == "fake") {
            return Err(format!("/{} needs a lead, and no account is set up to run it; add one with: busfactory account add <name> --provider <id>", c.name));
        }
        out.msgs.push(Msg::SubmitPrompt {
            text: format!("/route {name} {input}").trim_end().to_owned(),
        });
        Ok(())
    };
    match sub {
        "new" | "edit" => {
            if let Some(why) = c.env.lacking(c.name, LEAD | MCP, None) {
                return Err(format!("/route {sub} is not available: {why}"));
            }
            // `--write` is the owner's flag for this one run; `edit` always writes, to the one
            // route it names. Nothing else about the author's server can be asked for here.
            let (write, goal) = match rest.strip_prefix("--write") {
                Some(goal)
                    if sub == "new"
                        && (goal.is_empty() || goal.starts_with(char::is_whitespace)) =>
                {
                    (true, goal.trim())
                }
                _ => (sub == "edit", rest),
            };
            if sub == "new" {
                if goal.is_empty() {
                    return need(c, "a goal, in words");
                }
                return command(
                    out,
                    Command::RouteAuthor {
                        goal: goal.to_owned(),
                        write,
                        edit: None,
                    },
                );
            }
            match goal.split_once(char::is_whitespace) {
                Some((name, change)) if valid_name(name) && !change.trim().is_empty() => command(
                    out,
                    Command::RouteAuthor {
                        goal: change.trim().to_owned(),
                        write: true,
                        edit: Some(name.to_owned()),
                    },
                ),
                Some((name, _)) if !valid_name(name) => {
                    Err(SaveError::Name(name.to_owned()).to_string())
                }
                _ => need(c, "a route name and the change, in words"),
            }
        }
        "list" => command(out, Command::RouteFile(RouteFile::List)),
        "show" if rest.is_empty() => need(c, "a route name"),
        "show" => command(
            out,
            Command::RouteFile(RouteFile::Show(rest.to_owned())),
        ),
        "pin" if rest.is_empty() => need(c, "a route name"),
        "pin" => command(
            out,
            Command::RouteFile(RouteFile::Pin(rest.to_owned())),
        ),
        "unpin" => command(out, Command::RouteFile(RouteFile::Unpin)),
        "timeline" => command(
            out,
            Command::RouteFile(RouteFile::Timeline(
                Some(rest.to_owned()).filter(|r| !r.is_empty()),
            )),
        ),
        "save" => {
            let (mut name, mut user, mut force) = (None, false, false);
            for word in rest.split_whitespace() {
                match word {
                    "--user" => user = true,
                    "--force" => force = true,
                    w if w.starts_with("--") => {
                        return Err(format!("/route save: no flag {w} (--user, --force)"))
                    }
                    w if name.is_none() => name = Some(w),
                    _ => return Err("/route save takes one name".into()),
                }
            }
            let name = name.ok_or_else(|| format!("/{} save needs a name", c.name))?;
            // Before any file is looked at: the name is a name, never a path.
            if !valid_name(name) {
                return Err(SaveError::Name(name.to_owned()).to_string());
            }
            command(
                out,
                Command::RouteFile(RouteFile::Save {
                    name: name.to_owned(),
                    user,
                    force,
                }),
            )
        }
        "run" => run(rest, out),
        _ => run(c.args, out),
    }
}

/// `/runs`, `/runs inspect <run> [<node>]`, `/runs replay <run>`, `/runs compare <a> <b>` and `/runs repro <run>`. The terminal loop reads the
/// trace store; a run id is checked there, where the directory is.
fn recorded(c: &Call, out: &mut Out) -> Result<(), String> {
    let words: Vec<&str> = c.args.split_whitespace().collect();
    let query = match words.as_slice() {
        [] => RecordedRunsQuery::All,
        ["inspect", run] => RecordedRunsQuery::Inspect { run: (*run).to_owned(), node: None },
        ["inspect", run, node] => RecordedRunsQuery::Inspect { run: (*run).to_owned(), node: Some((*node).to_owned()) },
        ["replay", run] => RecordedRunsQuery::Replay((*run).to_owned()),
        ["compare", a, b] => RecordedRunsQuery::Compare { a: (*a).to_owned(), b: (*b).to_owned() },
        ["repro", run] => RecordedRunsQuery::Repro((*run).to_owned()),
        _ => return Err(format!("/{} takes no argument, inspect <run> [<node>], replay <run>, compare <a> <b> or repro <run>", c.name)),
    };
    command(out, Command::Runs(query))
}

/// `/sessions`: the live Claude Code sessions. The terminal loop runs `claude agents --json`.
fn sessions(c: &Call, out: &mut Out) -> Result<(), String> {
    if !c.args.is_empty() {
        return Err(format!("/{} takes no argument", c.name));
    }
    command(out, Command::Sessions(SessionsQuery::List))
}

/// `/tap <session>`: one session's tap, read-only.
fn tap_in(c: &Call, out: &mut Out) -> Result<(), String> {
    let id = c.args.trim();
    if id.is_empty() {
        return Err(format!(
            "/{} needs a session: an id, a prefix of one, a job id or a name",
            c.name
        ));
    }
    command(out, Command::Sessions(SessionsQuery::Tap(id.to_owned())))
}

/// `/quit`, `/exit` and `/q` share this: the same messages as the palette row, and no arguments.
fn quit(c: &Call, out: &mut Out) -> Result<(), String> {
    if !c.args.is_empty() {
        return Err(format!("/{} takes no arguments", c.name));
    }
    out.msgs.extend([
        Msg::Command(Command::CloseModal),
        Msg::Command(Command::Quit { force: false }),
    ]);
    Ok(())
}

/// `/fix <input>` and the other three are `/route <name> <input>`.
fn shorthand(c: &Call, out: &mut Out) -> Result<(), String> {
    command(
        out,
        Command::Route {
            name: c.name.to_owned(),
            input: c.args.to_owned(),
        },
    )
}

fn find(name: &str) -> Option<&'static Spec> {
    REGISTRY.iter().find(|s| s.name == name)
}

/// The specs on one surface, in that surface's order.
fn listed(pos: fn(&Surfaces) -> u8) -> Vec<&'static Spec> {
    let mut v: Vec<&Spec> = REGISTRY.iter().filter(|s| pos(&s.surfaces) > 0).collect();
    v.sort_by_key(|s| pos(&s.surfaces));
    v
}

impl Env<'_> {
    /// Why `spec` is not available right now, or `None` when it is. `run` is the run it would act
    /// on, when that is known yet: the state needs are only judged against one.
    fn unmet(&self, spec: &Spec, run: Option<ShiftId>) -> Option<String> {
        self.lacking(spec.name, spec.needs, run)
    }

    /// Why `needs` (a bit set) is not met right now for the command `name`, or `None` when it
    /// is. A subcommand that needs more than its row (`/route new`) asks this directly.
    fn lacking(&self, name: &str, needs: u8, run: Option<ShiftId>) -> Option<String> {
        let missing = |bit: u8| needs & bit != 0;
        if missing(RUNS) && self.runs.is_empty() {
            return Some("no run yet".into());
        }
        if missing(ROUTES) && !self.routes.iter().any(|w| w == name) {
            return Some(format!("no route named {name}"));
        }
        // The lead is the run these commands hand a call to, and a finished one takes none.
        let lead_shifts = self.lead.is_some_and(|l| {
            self.states
                .iter()
                .find(|(id, _)| *id == l)
                .is_none_or(|(_, st)| !st.is_terminal())
        });
        if missing(LEAD) && !lead_shifts {
            return Some("no lead is running".into());
        }
        let state = run
            .and_then(|r| self.states.iter().find(|(id, _)| *id == r))
            .map(|(_, st)| *st);
        if let Some(st) = state {
            let retryable = matches!(st, ShiftStatus::Failed | ShiftStatus::Partial);
            if (missing(RETRYABLE) && !retryable) || (missing(FINISHED) && !st.is_terminal()) {
                return Some(format!("the run is {}", st.as_value()));
            }
        }
        if missing(ACCOUNTS) && !self.accounts {
            return Some("no account is set up".into());
        }
        if missing(MCP) && !self.mcp {
            return Some("no MCP server is configured".into());
        }
        None
    }
}

/// The slash commands the popup offers right now: `(/name, args)` in order.
pub fn slash_offered(env: &Env) -> Vec<(String, &'static str)> {
    // What a bare `/retry` would act on: the focused card, else the lead.
    let fallback = env.focused.or(env.lead);
    listed(|s| s.slash)
        .into_iter()
        .filter(|s| {
            env.unmet(
                s,
                if s.scope == Scope::Run {
                    fallback
                } else {
                    None
                },
            )
            .is_none()
        })
        .map(|s| (format!("/{}", s.name), s.args))
        .collect()
}

/// The palette's command rows: `(id, label, hint)`, the id being the command's name.
pub fn palette_rows() -> Vec<(&'static str, &'static str, &'static str)> {
    listed(|s| s.palette)
        .into_iter()
        .map(|s| (s.name, s.label, s.hint))
        .collect()
}

/// The card menu's items: `(id, label)`.
pub fn menu_items() -> Vec<(&'static str, &'static str)> {
    listed(|s| s.menu)
        .into_iter()
        .map(|s| (s.name, s.label))
        .collect()
}

/// The help screen's command section: `(/name args, one line)`, for what is on the slash line.
pub fn help_lines() -> Vec<(String, &'static str)> {
    listed(|s| s.slash)
        .into_iter()
        .map(|s| {
            (
                if s.args.is_empty() {
                    format!("/{}", s.name)
                } else {
                    format!("/{} {}", s.name, s.args)
                },
                s.help,
            )
        })
        .collect()
}

/// The commands on the slash line as a Markdown table, in the slash order: name, arguments, the
/// `/help` line, and whether the command asks first. The README and `docs/spec/05-ui.md` carry
/// this text between `<!-- busfactory:commands:start -->` and `<!-- busfactory:commands:end -->`, and
/// `tests/docs_commands.rs` fails with the diff when either one drifts from the registry (and
/// rewrites them under `BUSFACTORY_UPDATE_DOCS=1`). A `|` inside a cell is escaped, because the
/// `/route` arguments have several.
pub fn table_markdown() -> String {
    let cell = |text: &str| text.replace('|', "\\|");
    let mut out =
        String::from("| Command | Arguments | What it does | Asks first |\n|---|---|---|---|\n");
    for s in listed(|s| s.slash) {
        let args = if s.args.is_empty() {
            String::new()
        } else {
            format!("`{}`", cell(s.args))
        };
        let asks = if s.asks.is_empty() { "no" } else { s.asks };
        out.push_str(&format!(
            "| `/{}` | {args} | {} | {} |\n",
            s.name,
            cell(s.help),
            cell(asks)
        ));
    }
    out
}

/// Runs a command that was picked on the palette or the card menu. `run` is the card's run for
/// the menu. Unknown names do nothing.
pub fn pick(name: &str, via: Via, run: Option<ShiftId>, env: &Env, out: &mut Out) {
    let Some(spec) = find(name) else { return };
    let call = Call {
        name: spec.name,
        via,
        line: "",
        args: "",
        target: run.map(ModelTarget::Run),
        env,
    };
    // A pick has no way to show a notice, and none of the picked commands has a bad shape.
    let _ = (spec.run)(&call, out);
}

/// A `/login` line with something after the provider: a key typed where it would stay in the
/// history and the scrollback.
pub fn carries_key(line: &str) -> bool {
    let mut words = line.split_whitespace();
    words.next() == Some("/login") && words.nth(1).is_some()
}

/// What `/mcp` asks for (#476).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum McpCmd {
    /// The whole session's set, or with a client its own set.
    Allow {
        cap: String,
        client: Option<String>,
    },
    Deny {
        cap: String,
        client: Option<String>,
    },
    Status,
    /// Writes what is allowed to `[control] mcp_allow` (#516).
    Save,
    Lock,
    Unlock,
}

/// The arguments of a `/mcp` line. `Err` is the usage sentence.
pub fn parse_mcp(args: &str) -> Result<McpCmd, String> {
    let mut w = args.split_whitespace();
    match (w.next(), w.next(), w.next(), w.next()) {
        (Some(verb @ ("allow" | "deny")), Some(cap), client, None) => {
            let (cap, client) = (cap.to_owned(), client.map(busfactory_core::remote::client_name));
            Ok(if verb == "allow" { McpCmd::Allow { cap, client } } else { McpCmd::Deny { cap, client } })
        }
        (Some("status"), None, None, None) => Ok(McpCmd::Status),
        (Some("save"), None, None, None) => Ok(McpCmd::Save),
        (Some("lock"), None, None, None) => Ok(McpCmd::Lock),
        (Some("unlock"), None, None, None) => Ok(McpCmd::Unlock),
        _ => Err(format!("usage: /mcp allow <cap> [client] | deny <cap> [client] | status | save | lock | unlock. Capabilities: {}", busfactory_core::mcp_caps::ALL.join(", "))),
    }
}

/// What a line of text means: a slash command becomes the messages it stands for, anything else
/// is a prompt for the lead (which `reduce` hands on, or turns into an assign for `@driver-`).
pub fn send(line: &str, env: &Env) -> Sent {
    let line = line.trim();
    let Some(rest) = line.strip_prefix('/') else {
        return Sent::Msgs(vec![Msg::SubmitPrompt {
            text: line.to_owned(),
        }]);
    };
    let (word, args) = rest
        .split_once(char::is_whitespace)
        .map_or((rest, ""), |(w, a)| (w, a.trim()));
    let Some(spec) = REGISTRY
        .iter()
        .find(|s| s.surfaces.slash > 0 && s.name == word)
    else {
        return Sent::Bad(format!("no command /{word} (try /help)"));
    };
    if let Some(why) = env.unmet(spec, None) {
        return Sent::Bad(format!("/{word} is not available: {why}"));
    }
    let (target, args) = if spec.scope == Scope::Run {
        match parse_target(args, env) {
            Ok((t, rest)) => (Some(t), rest),
            Err(why) => return Sent::Bad(why),
        }
    } else {
        (None, args)
    };
    // A command that only fits a run in some state is judged against the run it resolved to.
    let run = match target {
        Some(ModelTarget::Run(r)) => Some(r),
        Some(ModelTarget::Lead) => env.lead,
        _ => None,
    };
    if let Some(why) = env.unmet(spec, run) {
        return Sent::Bad(format!("/{word} is not available: {why}"));
    }
    let mut out = Out::default();
    match (spec.run)(
        &Call {
            name: spec.name,
            via: Via::Slash,
            line,
            args,
            target,
            env,
        },
        &mut out,
    ) {
        Ok(()) if out.login.is_some() => {
            Sent::Login(out.login.take().unwrap_or_default(), out.msgs)
        }
        Ok(()) => Sent::Msgs(out.msgs),
        Err(why) => Sent::Bad(why),
    }
}

/// The `@target` that starts `args`, and the rest. `@lead`, `@instructor` and `@navigator` are the
/// seats; otherwise the word is a driver (its newest shift) or a unique prefix of a shift id. No
/// target means the focused card, else the lead. `@driver-<name>` is a mention, not a target.
pub fn parse_target<'a>(args: &'a str, env: &Env) -> Result<(ModelTarget, &'a str), String> {
    let args = args.trim_start();
    let fallback = env.focused.map_or(ModelTarget::Lead, ModelTarget::Run);
    let Some(word) = args
        .split_whitespace()
        .next()
        .filter(|w| w.starts_with('@') && !w.starts_with("@driver-"))
    else {
        return Ok((fallback, args));
    };
    let rest = args[word.len()..].trim_start();
    let name = &word[1..];
    let target = match name {
        "lead" => ModelTarget::Lead,
        "instructor" => ModelTarget::Instructor,
        "navigator" => ModelTarget::Navigator,
        _ => match env.runs.iter().rev().find(|(_, driver)| driver == name) {
            Some((run, _)) => ModelTarget::Run(*run),
            None => {
                let up = name.to_uppercase();
                let hits: Vec<&ShiftId> = env
                    .runs
                    .iter()
                    .map(|(r, _)| r)
                    .filter(|r| r.to_string().starts_with(&up))
                    .collect();
                match hits[..] {
                    [one] => ModelTarget::Run(*one),
                    [] => return Err(format!("no driver or run matches @{name}")),
                    _ => {
                        let list: Vec<String> = hits.iter().map(|r| r.to_string()).collect();
                        return Err(format!("@{name} matches {}", list.join(", ")));
                    }
                }
            }
        },
    };
    Ok((target, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The command names in the table of 05 section 4 (the block between the markers), without
    /// the slash.
    fn spec_slash_names() -> Vec<String> {
        let spec = include_str!("../../../docs/spec/05-ui.md");
        let start = spec
            .find("<!-- busfactory:commands:start -->")
            .expect("the start marker");
        let end = spec
            .find("<!-- busfactory:commands:end -->")
            .expect("the end marker");
        let mut names: Vec<String> = spec[start..end]
            .lines()
            .filter_map(|l| l.strip_prefix("| `/"))
            .filter_map(|l| l.split('`').next())
            .map(str::to_owned)
            .collect();
        names.sort();
        names
    }

    #[test]
    fn login_refuses_anything_after_the_provider_and_never_echoes_it() {
        let env = Env::bare(&[], &[]);
        for line in [
            "/login anthropic sk-ant-api03-abcdef",
            "/login anthropic --key sk-1 sk-2",
        ] {
            let Sent::Bad(why) = send(line, &env) else {
                panic!("{line} is refused")
            };
            assert!(
                why.contains("anthropic") && why.contains("[redacted]"),
                "{why}"
            );
            assert!(!why.contains("sk-"), "{why}");
        }
        assert!(carries_key("/login anthropic sk-ant-api03-abcdef"));
        assert!(
            !carries_key("/login anthropic")
                && !carries_key("/login")
                && !carries_key("/model a b")
        );
    }

    #[test]
    fn logout_names_an_account_that_exists() {
        let names = vec!["work".to_owned()];
        let env = Env {
            account_names: &names,
            ..Env::bare(&[], &[])
        };
        let m = |l: &str| match send(l, &env) {
            Sent::Msgs(m) => m
                .iter()
                .map(|m| format!("{m:?}"))
                .collect::<Vec<_>>()
                .join("|"),
            Sent::Login(..) => "login".to_owned(),
            Sent::Bad(why) => format!("BAD {why}"),
        };
        assert_eq!(
            m("/logout work"),
            "Command(OpenScreen(ConfirmLogout(AccountName(\"work\"))))"
        );
        assert_eq!(m("/logout"), "BAD /logout needs an account");
        assert_eq!(m("/logout nobody"), "BAD /logout: no account named nobody");
    }

    #[test]
    fn quit_exit_and_q_quit_like_the_palette_row() {
        let want = "Command(CloseModal)|Command(Quit { force: false })";
        for word in ["/quit", "/exit", "/q"] {
            assert_eq!(msgs(word, &[], &[]), want, "{word}");
        }
    }

    #[test]
    fn quit_with_arguments_is_refused_with_one_line() {
        for line in ["/quit now", "/exit now", "/q now", "/quit --force"] {
            let got = msgs(line, &[], &[]);
            assert!(got.starts_with("BAD /"), "{line}: {got}");
            assert!(
                !got.contains("Quit") && !got.contains('\n'),
                "{line}: {got}"
            );
        }
    }

    #[test]
    fn quit_exit_and_q_are_in_help() {
        let help: Vec<String> = help_lines().into_iter().map(|(e, _)| e).collect();
        for e in ["/quit", "/exit", "/q"] {
            assert!(help.contains(&e.to_owned()), "{e} is not in /help");
        }
    }

    #[test]
    fn registry_matches_spec_05_section_4() {
        let mut ours: Vec<String> = REGISTRY
            .iter()
            .filter(|s| s.surfaces.slash > 0)
            .map(|s| s.name.to_owned())
            .collect();
        ours.sort();
        assert_eq!(
            ours,
            spec_slash_names(),
            "a slash command is in the registry and in 05 section 4, or in neither"
        );
    }

    #[test]
    fn every_registry_entry_has_help_and_a_surface() {
        for s in REGISTRY {
            assert!(!s.help.is_empty(), "{} has no help", s.name);
            let on = &s.surfaces;
            assert!(
                on.slash + on.palette + on.menu > 0,
                "{} is on no surface",
                s.name
            );
            if on.palette > 0 || on.menu > 0 {
                assert!(!s.label.is_empty(), "{} has no label", s.name);
            }
        }
        let names: std::collections::BTreeSet<_> = REGISTRY.iter().map(|s| s.name).collect();
        assert_eq!(names.len(), REGISTRY.len(), "names are unique");
        for pos in [
            (|s: &Surfaces| s.slash) as fn(&Surfaces) -> u8,
            |s| s.palette,
            |s| s.menu,
        ] {
            let n = listed(pos).len();
            let got: Vec<u8> = listed(pos).iter().map(|s| pos(&s.surfaces)).collect();
            assert_eq!(
                got,
                (1..=n as u8).collect::<Vec<_>>(),
                "positions run 1..n with no gap or repeat"
            );
        }
    }

    #[test]
    fn palette_rows_and_menu_items_come_from_the_registry() {
        let ids: Vec<&str> = palette_rows().iter().map(|r| r.0).collect();
        assert_eq!(
            ids,
            [
                "drivers",
                "accounts",
                "help",
                "lead",
                "permission",
                "transfer",
                "clear",
                "rail",
                "compact",
                "quit"
            ]
        );
        assert_eq!(
            palette_rows()[5],
            ("transfer", "write a transfer", "/transfer")
        );
        let menu: Vec<&str> = menu_items().iter().map(|r| r.0).collect();
        assert_eq!(
            menu,
            [
                "open",
                "cancel",
                "fork",
                "resume",
                "copy_id",
                "copy_result",
                "status",
                "cost"
            ]
        );
        assert_eq!(menu_items()[0], ("open", "Open transcript"));
    }

    fn msgs(line: &str, drivers: &[String], routes: &[String]) -> String {
        match send(
            line,
            &Env {
                lead: Some(lead_shift()),
                ..Env::bare(drivers, routes)
            },
        ) {
            Sent::Msgs(m) => m
                .iter()
                .map(|m| format!("{m:?}"))
                .collect::<Vec<_>>()
                .join("|"),
            Sent::Login(p, _) => format!("LOGIN {p}"),
            Sent::Bad(why) => format!("BAD {why}"),
        }
    }

    #[test]
    fn an_all_attached_route_starts_with_no_lead_and_only_the_fake_account() {
        let (fake, attached) = (["fake".to_owned()], ["xl".to_owned()]);
        let env = Env {
            account_names: &fake,
            attached_routes: &attached,
            ..Env::bare(&[], &[])
        };
        let m = |line: &str| match send(line, &env) {
            Sent::Msgs(m) => format!("{m:?}"),
            Sent::Bad(why) => format!("BAD {why}"),
            Sent::Login(..) => unreachable!(),
        };
        assert_eq!(
            m("/route run xl go"),
            "[Command(Route { name: \"xl\", input: \"go\" })]"
        );
        assert!(m("/route other go").starts_with("BAD /route needs a lead"));
    }

    #[test]
    fn route_subcommands_are_file_commands_and_run_is_the_old_command() {
        let m = |line: &str| msgs(line, &[], &[]);
        assert_eq!(m("/route list"), "Command(RouteFile(List))");
        assert_eq!(
            m("/route show review"),
            "Command(RouteFile(Show(\"review\")))"
        );
        assert_eq!(m("/route show"), "BAD /route needs a route name");
        assert_eq!(
            m("/route save review"),
            "Command(RouteFile(Save { name: \"review\", user: false, force: false }))"
        );
        assert_eq!(
            m("/route save --force review --user"),
            "Command(RouteFile(Save { name: \"review\", user: true, force: true }))"
        );
        assert_eq!(m("/route save"), "BAD /route save needs a name");
        assert!(m("/route save a b").starts_with("BAD"));
        assert!(m("/route save --nope x").starts_with("BAD"));
        // A bad name never becomes a message, so nothing downstream can look at the disk for it.
        for bad in ["../x", "A", ".x", "a/b", "-x"] {
            assert!(
                m(&format!("/route save {bad}")).starts_with("BAD `"),
                "{bad}"
            );
        }
        assert_eq!(
            m("/route run review the diff"),
            m("/route review the diff")
        );
    }

    #[test]
    fn route_new_needs_a_goal_and_a_lead() {
        let drivers: Vec<String> = Vec::new();
        let routes: Vec<String> = Vec::new();
        let bare = Env::bare(&drivers, &routes);
        let with_lead = Env {
            lead: Some(lead_shift()),
            ..bare
        };
        let said = |env: &Env, line: &str| match send(line, env) {
            Sent::Msgs(m) => m
                .iter()
                .map(|m| format!("{m:?}"))
                .collect::<Vec<_>>()
                .join("|"),
            Sent::Login(p, _) => format!("LOGIN {p}"),
            Sent::Bad(why) => format!("BAD {why}"),
        };
        assert_eq!(
            said(&bare, "/route new review a pull request"),
            "BAD /route new is not available: no lead is running"
        );
        assert_eq!(
            said(&with_lead, "/route new"),
            "BAD /route needs a goal, in words"
        );
        assert_eq!(
            said(&with_lead, "/route new review a pull request and leave a summary"),
            "Command(RouteAuthor { goal: \"review a pull request and leave a summary\", write: false, edit: None })"
        );
    }

    #[test]
    fn write_is_the_owners_flag_for_one_run_and_edit_names_its_route() {
        let drivers: Vec<String> = Vec::new();
        let routes: Vec<String> = Vec::new();
        let env = Env {
            lead: Some(lead_shift()),
            ..Env::bare(&drivers, &routes)
        };
        let said = |line: &str| match send(line, &env) {
            Sent::Msgs(m) => m
                .iter()
                .map(|m| format!("{m:?}"))
                .collect::<Vec<_>>()
                .join("|"),
            Sent::Login(p, _) => format!("LOGIN {p}"),
            Sent::Bad(why) => format!("BAD {why}"),
        };
        assert_eq!(
            said("/route new --write review a pull request"),
            "Command(RouteAuthor { goal: \"review a pull request\", write: true, edit: None })"
        );
        // `--write` with no goal, or glued to a word, is not the flag.
        assert_eq!(
            said("/route new --write"),
            "BAD /route needs a goal, in words"
        );
        assert_eq!(
            said("/route new --writeable idea"),
            "Command(RouteAuthor { goal: \"--writeable idea\", write: false, edit: None })"
        );
        assert_eq!(
            said("/route edit review add a test stop"),
            "Command(RouteAuthor { goal: \"add a test stop\", write: true, edit: Some(\"review\") })"
        );
        assert_eq!(
            said("/route edit review"),
            "BAD /route needs a route name and the change, in words"
        );
        assert!(
            said("/route edit ../x change it").starts_with("BAD `../x` is not a route name")
        );
        // Every way into the author carries a yes or no for `--allow write` and nothing more:
        // `gates` and `run` are not in the command at all.
        for line in [
            "/route new g",
            "/route new --write g",
            "/route edit r c",
        ] {
            assert!(
                said(line).starts_with("Command(RouteAuthor { goal:"),
                "{line}"
            );
        }
    }

    fn lead_shift() -> ShiftId {
        "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap()
    }

    #[test]
    fn send_table_covers_every_existing_command_unchanged() {
        let drivers = vec!["search".to_owned()];
        let m = |line: &str| msgs(line, &drivers, &["fix".to_owned()]);
        assert!(m("/fork try the other way")
            .starts_with("SubmitPrompt { text: \"/fork try the other way\" }"));
        assert!(m("/compact").contains("/compact"));
        assert!(
            m("/assign search map it").contains("AssignDriver")
                && m("/assign search map it").contains("map it")
        );
        assert!(m("/assign nobody map it").starts_with("BAD"));
        assert!(m("/assign search").starts_with("BAD"));
        assert_eq!(m("/clear"), "Command(OpenScreen(ConfirmClear))");
        assert_eq!(m("/transfer"), "Command(CreateTransfer { outcome: None })");
        assert!(m("/logbook now ship it")
            .contains("LogbookUpdate { section: \"now\", text: \"ship it\" }"));
        assert!(m("/logbook now").starts_with("BAD"));
        assert_eq!(
            m("/model opus"),
            "Command(SetModel { target: Lead, model: \"opus\" })"
        );
        assert_eq!(m("/model"), "Command(OpenScreen(Models(Lead)))");
        assert_eq!(
            m("/instructor opus"),
            "Command(SetModel { target: Instructor, model: \"opus\" })"
        );
        assert_eq!(
            m("/instructor off"),
            "Command(SetModel { target: Instructor, model: \"off\" })"
        );
        assert_eq!(
            m("/navigator fast"),
            "Command(SetModel { target: Navigator, model: \"fast\" })"
        );
        assert_eq!(m("/instructor"), "BAD /instructor needs a model or off");
        assert_eq!(
            m("/model @instructor off"),
            "Command(SetModel { target: Instructor, model: \"off\" })"
        );
        assert!(m("/route review the diff")
            .contains("Route { name: \"review\", input: \"the diff\" }"));
        assert_eq!(
            m("/route run review the diff"),
            m("/route review the diff")
        );
        assert_eq!(m("/route run"), "BAD /route needs a route name");
        assert!(m("/fix the bug").contains("Route { name: \"fix\", input: \"the bug\" }"));
        assert_eq!(
            m("/build x"),
            "BAD /build is not available: no route named build"
        );
        assert_eq!(m("/drivers"), "Command(OpenScreen(Drivers))");
        assert_eq!(m("/accounts"), "Command(OpenScreen(Accounts))");
        assert_eq!(m("/login"), "Command(OpenScreen(Providers))");
        assert_eq!(m("/login anthropic"), "LOGIN anthropic");
        assert_eq!(
            m("/login sk-ant-123"),
            "BAD /login: no provider named sk-ant-123 (/login lists them)"
        );
        assert_eq!(m("/help"), "Command(OpenHelp)");
        assert_eq!(m("/nope"), "BAD no command /nope (try /help)");
        assert_eq!(m("hello"), "SubmitPrompt { text: \"hello\" }");
    }

    fn runs() -> Vec<(ShiftId, String)> {
        ["grep", "search", "grep"]
            .iter()
            .map(|a| (ShiftId::new(), (*a).to_owned()))
            .collect()
    }

    #[test]
    fn target_resolves_driver_run_prefix_lead_instructor_navigator_and_fallbacks() {
        let rs = runs();
        let lead = ShiftId::new();
        let card = rs[1].0;
        let mut env = Env {
            runs: &rs,
            lead: Some(lead),
            ..Env::bare(&[], &[])
        };
        let t = |env: &Env, s: &str| parse_target(s, env).map(|(t, rest)| (t, rest.to_owned()));
        // The newest run of the driver.
        assert_eq!(
            t(&env, "@grep haiku"),
            Ok((ModelTarget::Run(rs[2].0), "haiku".into()))
        );
        assert_eq!(
            t(&env, "@search haiku"),
            Ok((ModelTarget::Run(rs[1].0), "haiku".into()))
        );
        // A run id prefix.
        let id = rs[0].0.to_string();
        assert_eq!(
            t(&env, &format!("@{} x", &id[..20])),
            Ok((ModelTarget::Run(rs[0].0), "x".into()))
        );
        assert_eq!(t(&env, "@lead x"), Ok((ModelTarget::Lead, "x".into())));
        assert_eq!(
            t(&env, "@instructor off"),
            Ok((ModelTarget::Instructor, "off".into()))
        );
        assert_eq!(
            t(&env, "@navigator fast"),
            Ok((ModelTarget::Navigator, "fast".into()))
        );
        // No target: the lead, or the focused card.
        assert_eq!(t(&env, "opus"), Ok((ModelTarget::Lead, "opus".into())));
        env.focused = Some(card);
        assert_eq!(t(&env, "opus"), Ok((ModelTarget::Run(card), "opus".into())));
        assert!(t(&env, "@nobody x").is_err());
    }

    #[test]
    fn model_at_driver_changes_that_run_and_a_focused_card_is_the_default() {
        let rs = runs();
        let card = rs[1].0;
        let mut env = Env {
            runs: &rs,
            ..Env::bare(&[], &[])
        };
        let line = |env: &Env, l: &str| match send(l, env) {
            Sent::Msgs(m) => match &m[..] {
                [Msg::Command(Command::SetModel { target, model })] => Ok((*target, model.clone())),
                other => panic!("{other:?}"),
            },
            Sent::Login(..) => panic!("/model never logs in"),
            Sent::Bad(why) => Err(why),
        };
        assert_eq!(
            line(&env, "/model @grep haiku"),
            Ok((ModelTarget::Run(rs[2].0), "haiku".into()))
        );
        assert_eq!(
            line(&env, "/model @lead haiku"),
            Ok((ModelTarget::Lead, "haiku".into()))
        );
        assert_eq!(
            line(&env, "/model haiku"),
            Ok((ModelTarget::Lead, "haiku".into()))
        );
        env.focused = Some(card);
        assert_eq!(
            line(&env, "/model haiku"),
            Ok((ModelTarget::Run(card), "haiku".into()))
        );
        // With no reference the line opens the picker for that target.
        let Sent::Msgs(m) = send("/model @grep", &env) else {
            panic!("the picker opens")
        };
        assert!(
            matches!(&m[..], [Msg::Command(Command::OpenScreen(Screen::Models(ModelTarget::Run(r))))] if *r == rs[2].0),
            "{m:?}"
        );
    }

    #[test]
    fn ambiguous_run_prefix_is_a_notice_with_candidates() {
        let rs = runs();
        let env = Env {
            runs: &rs,
            ..Env::bare(&[], &[])
        };
        // Every ULID made in this test starts with the same few characters.
        let common: String = rs[0].0.to_string().chars().take(4).collect();
        let err = parse_target(&format!("@{common} x"), &env).unwrap_err();
        assert!(err.starts_with(&format!("@{common} matches ")), "{err}");
        assert!(
            err.contains(&rs[0].0.to_string()) && err.contains(&rs[2].0.to_string()),
            "{err}"
        );
    }

    #[test]
    fn driver_mention_prefix_is_never_a_command() {
        let drivers = vec!["grep".to_owned()];
        assert_eq!(
            msgs("@driver-grep find it", &drivers, &[]),
            "SubmitPrompt { text: \"@driver-grep find it\" }"
        );
        let env = Env::bare(&drivers, &[]);
        assert_eq!(
            parse_target("@driver-grep x", &env),
            Ok((ModelTarget::Lead, "@driver-grep x"))
        );
    }

    #[test]
    fn a_need_that_is_not_met_is_a_notice_and_the_popup_leaves_the_command_out() {
        let env = Env::bare(&[], &[]);
        assert!(slash_offered(&env).iter().all(|(n, _)| n != "/fix"));
        let wf = ["fix".to_owned()];
        assert!(
            slash_offered(&Env::bare(&[], &wf))
                .iter()
                .all(|(n, _)| n != "/fix"),
            "a route command needs a lead as well"
        );
        assert!(slash_offered(&Env {
            lead: Some(lead_shift()),
            ..Env::bare(&[], &wf)
        })
        .iter()
        .any(|(n, _)| n == "/fix"));
        assert_eq!(slash_offered(&env).len(), 25);
        let spec = find("open").unwrap();
        assert_eq!(env.unmet(spec, None).as_deref(), Some("no run yet"));
    }

    /// A session with a lead and three drivers in different states, for the per-shift commands.
    struct Session {
        runs: Vec<(ShiftId, String)>,
        states: Vec<(ShiftId, ShiftStatus)>,
    }

    fn session() -> Session {
        let rows = [
            ("lead", ShiftStatus::Running),
            ("grep", ShiftStatus::Running),
            ("search", ShiftStatus::Failed),
            ("review", ShiftStatus::Completed),
        ];
        let runs: Vec<(ShiftId, String)> = rows
            .iter()
            .map(|(a, _)| (ShiftId::new(), (*a).to_owned()))
            .collect();
        let states = runs
            .iter()
            .zip(rows)
            .map(|((id, _), (_, st))| (*id, st))
            .collect();
        Session { runs, states }
    }

    fn env(s: &Session) -> Env<'_> {
        Env {
            runs: &s.runs,
            states: &s.states,
            lead: Some(s.runs[0].0),
            ..Env::bare(&[], &[])
        }
    }

    fn sent(line: &str, env: &Env) -> String {
        match send(line, env) {
            Sent::Msgs(m) => m
                .iter()
                .map(|m| format!("{m:?}"))
                .collect::<Vec<_>>()
                .join("|"),
            Sent::Login(p, _) => format!("LOGIN {p}"),
            Sent::Bad(why) => format!("BAD {why}"),
        }
    }

    #[test]
    fn telemetry_opens_its_screen_and_takes_no_argument_555() {
        let s = session();
        let e = env(&s);
        assert_eq!(sent("/telemetry", &e), "Command(OpenScreen(Telemetry))");
        assert!(sent("/telemetry now", &e).starts_with("BAD"));
    }

    #[test]
    fn every_run_command_resolves_the_target_the_same_way() {
        let s = session();
        let (lead, grep, search) = (s.runs[0].0, s.runs[1].0, s.runs[2].0);
        let prefix = grep.to_string();
        let mut e = env(&s);
        // (line, what the command sends for the run it resolves to, with `{}` for the shift)
        let rows = [
            ("/background", "Command(Background { shift: {} })"),
            ("/log", "Command(OpenTranscript({}))"),
            ("/status", "Command(OpenScreen(ShiftStatus({})))"),
            (
                "/message hi",
                "Command(SendMessage { run: {}, text: \"hi\" })",
            ),
        ];
        for (line, want) in rows {
            let (word, rest) = line.split_once(' ').map_or((line, ""), |(w, r)| (w, r));
            let with = |t: &str| format!("{word} {t} {rest}").trim().to_owned();
            e.focused = None;
            assert_eq!(
                sent(&with("@grep"), &e),
                want.replace("{}", &format!("{grep:?}")),
                "{line} @driver"
            );
            assert_eq!(
                sent(&with(&format!("@{prefix}")), &e),
                want.replace("{}", &format!("{grep:?}")),
                "{line} @runprefix"
            );
            assert_eq!(
                sent(&with("@lead"), &e),
                want.replace("{}", &format!("{lead:?}")),
                "{line} @lead"
            );
            assert_eq!(
                sent(&with(""), &e),
                want.replace("{}", &format!("{lead:?}")),
                "{line} lead fallback"
            );
            e.focused = Some(search);
            assert_eq!(
                sent(&with(""), &e),
                want.replace("{}", &format!("{search:?}")),
                "{line} focused card"
            );
        }
    }

    #[test]
    fn cancel_asks_on_the_lead_and_not_on_a_worker() {
        let s = session();
        let e = env(&s);
        assert_eq!(
            sent("/cancel @lead", &e),
            format!("Command(OpenScreen(ConfirmCancel({:?})))", s.runs[0].0)
        );
        assert_eq!(
            sent("/cancel @grep", &e),
            format!("Command(Cancel {{ shift: {:?} }})", s.runs[1].0)
        );
    }

    #[test]
    fn retry_and_resume_are_notices_in_the_wrong_state() {
        let s = session();
        let e = env(&s);
        assert_eq!(
            sent("/retry @grep", &e),
            "BAD /retry is not available: the shift is running"
        );
        assert_eq!(
            sent("/retry @search", &e),
            format!("Command(Retry {{ shift: {:?} }})", s.runs[2].0)
        );
        assert_eq!(
            sent("/resume @grep go on", &e),
            "BAD /resume is not available: the run is running"
        );
        assert!(sent("/resume @review go on", &e).contains("message: \"go on\""));
        assert!(sent("/resume @review", &e).contains("message: \"continue\""));
        let offered: Vec<String> = slash_offered(&e).into_iter().map(|(n, _)| n).collect();
        assert!(
            offered.contains(&"/status".to_owned()) && !offered.contains(&"/retry".to_owned()),
            "{offered:?}"
        );
        let focused = Env {
            focused: Some(s.runs[2].0),
            ..e
        };
        assert!(slash_offered(&focused).iter().any(|(n, _)| n == "/retry"));
    }

    #[test]
    fn status_takes_a_seat_and_cost_without_a_target_is_the_session_table() {
        let s = session();
        let e = env(&s);
        assert_eq!(
            sent("/status @instructor", &e),
            "Command(OpenScreen(InstructorStatus))"
        );
        assert_eq!(
            sent("/status @navigator", &e),
            "Command(OpenScreen(NavigatorStatus))"
        );
        assert_eq!(
            sent("/cancel @instructor", &e),
            "BAD /cancel takes a run, not a seat"
        );
        assert_eq!(sent("/cost", &e), "Command(OpenScreen(Cost))");
        let focused = Env {
            focused: Some(s.runs[1].0),
            ..e
        };
        assert_eq!(
            sent("/cost", &focused),
            "Command(OpenScreen(Cost))",
            "a focused card does not turn it into a status"
        );
        assert_eq!(
            sent("/cost @grep", &e),
            format!("Command(OpenScreen(ShiftStatus({:?})))", s.runs[1].0)
        );
        assert_eq!(sent("/message @grep", &e), "BAD /message needs a message");
    }

    #[test]
    fn route_commands_need_a_lead_that_is_still_running() {
        let s = session();
        let wf = ["review".to_owned()];
        let lead = s.runs[0].0;
        let done: Vec<(ShiftId, ShiftStatus)> = s
            .states
            .iter()
            .map(|(id, st)| {
                (
                    *id,
                    if *id == lead {
                        ShiftStatus::Completed
                    } else {
                        *st
                    },
                )
            })
            .collect();
        let finished = Env {
            runs: &s.runs,
            states: &done,
            lead: Some(lead),
            ..Env::bare(&[], &wf)
        };
        let running = Env {
            runs: &s.runs,
            states: &s.states,
            lead: Some(lead),
            ..Env::bare(&[], &wf)
        };
        for line in [
            "/review the diff",
            "/route review the diff",
            "/route run review the diff",
            "/route new a goal",
            "/route edit review add a stop",
        ] {
            assert!(
                sent(line, &finished).starts_with("BAD /")
                    && sent(line, &finished).ends_with("is not available: no lead is running"),
                "{line}: {}",
                sent(line, &finished)
            );
            assert!(
                !sent(line, &running).starts_with("BAD"),
                "{line}: {}",
                sent(line, &running)
            );
        }
        assert!(slash_offered(&finished).iter().all(|(n, _)| n != "/review"));
        assert!(slash_offered(&running).iter().any(|(n, _)| n == "/review"));
        // A route that does not exist is still the first thing the notice says.
        assert_eq!(
            sent("/build x", &finished),
            "BAD /build is not available: no route named build"
        );
    }

    #[test]
    fn the_run_commands_send_the_existing_variants() {
        // No new `Command` variant: each row maps onto one the keys already use.
        let s = session();
        let e = env(&s);
        for (line, variant) in [
            ("/cancel @grep", "Cancel"),
            ("/retry @search", "Retry"),
            ("/message @grep x", "SendMessage"),
            ("/resume @review", "Resume"),
            ("/background @grep", "Background"),
            ("/log @grep", "OpenTranscript"),
        ] {
            assert!(
                sent(line, &e).starts_with(&format!("Command({variant}")),
                "{line}"
            );
        }
    }
}
