//! Terminal setup, the panic hook and the event loop (the only file that touches a real tty).

use std::io::{self, Stdout, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use busfactory_core::persist::session::SessionWriter;
use busfactory_core::remote::Remote;
use busfactory_core::state::store::Store;
use busfactory_core::state::value::{as_str, get};
use busfactory_core::state::{shift_key, ANIMATING, MODAL};
use busfactory_core::{
    App, BusfactoryError, ClientEvent, Command, KeyCode, KeyEvent, Msg, Screen, ShiftId, Ticker,
    UiIntent, MSG_CAPACITY,
};
use busfactory_graph::{Graph, Value};
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyEventKind, MouseButton,
    MouseEventKind,
};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use crossterm::{cursor, execute};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

use crate::input::{self, AccountOp, Clip, Context, Input, Job, MouseMode};
use crate::keys::{Ctx, Keymap};
use crate::layout::Layout;
use crate::theme::Theme;
use crate::ui::{Chrome, Prompt, Ui};
use crate::view;

/// How many times `restore` has run. The panic-hook test reads it.
pub static RESTORES: AtomicUsize = AtomicUsize::new(0);

/// The second `Ctrl+c` within this window quits (05 section 4).
const QUIT_WINDOW: Duration = Duration::from_secs(2);

/// What the terminal loop is told by whoever launched it.
pub struct Options {
    pub hz: u32,
    pub theme: Theme,
    pub keys: Keymap,
    pub prompt: Prompt,
    /// `[ui] mouse` and `--no-mouse`.
    pub mouse: bool,
    /// `$TERM`, to turn the mouse off where the terminal cannot report it.
    pub term: Option<String>,
    /// `state/ui.toml`, where dragged sizes are kept.
    pub layout_file: Option<PathBuf>,
    /// `[ui] log_rows`: the log's height until the user drags its border.
    pub log_rows: u16,
    /// Messages from runs started outside the loop (the orchestrator's channel).
    pub msgs: Option<mpsc::Receiver<Msg>>,
    /// Sees every message before the loop steps it, for what must follow `DriversReloaded` and
    /// the like outside the graph.
    #[allow(clippy::type_complexity)]
    pub watch: Option<Box<dyn FnMut(&Msg)>>,
    /// Samples resident memory in MiB for the status bar's `mem` segment (`-v`), every 10 s
    /// (`eng:mem`, 08 section 5).
    pub mem: Option<fn() -> Option<u32>>,
    /// Sees every message a key or a click produced, before the loop steps it: how a permission
    /// answer or a message reaches the run's mailbox, which the graph does not hold.
    #[allow(clippy::type_complexity)]
    pub user: Option<Box<dyn FnMut(&Msg)>>,
    /// Writes `msgs.jsonl`, the commit log and each run's `transcript.jsonl` as the session goes.
    pub writer: Option<SessionWriter>,
    /// `<session>/runs`, where a finished run's transcript is read back from.
    pub runs_dir: Option<PathBuf>,
    /// Where a new driver definition is written (`n` on the drivers screen).
    pub drivers_dir: Option<PathBuf>,
    /// The drivers screen's `v`: validates the definition and says what it found.
    pub validate: Option<Validator>,
    /// The accounts screen's `t`, `a` and `d`: what was done, in a line.
    pub account: Option<AccountHook>,
    /// The providers whose definition carries a browser login (`/login` shows its modal for them).
    pub oauth_providers: Vec<String>,
    /// Where `/route list`, `show` and `save` find the files. Without it they do nothing.
    pub routes: Option<crate::routes::RouteFiles>,
    /// `<state>/route-runs`, where the diagram reads a run's state (#518).
    pub journals: Option<PathBuf>,
    /// The project directory, whose runs the diagram follows.
    pub project: Option<PathBuf>,
    /// Where `/runs` reads recorded runs (`<state>/traces`). Without it `/runs` does nothing.
    pub recorded: Option<PathBuf>,
    /// Where `/sessions` and `/tap` look (#355). Without it they do nothing.
    pub sessions: Option<crate::sessions::Setup>,
    /// The route tool and the token that ends the runs it starts without a lead (#531): the
    /// attached driver's start, status, cancel and resume go through it.
    pub leadless: Option<(
        std::sync::Arc<busfactory_core::tools::RunRoute>,
        tokio_util::sync::CancellationToken,
    )>,
    /// The fleet behind the depot screen (#421). Without it the screen says it has no fleet.
    pub depot: Option<crate::depot::Setup>,
    /// What a client of `busfactory mcp` sends through the session's control socket (#274). Its
    /// messages take the same `step` as the keyboard's.
    pub remote: Option<mpsc::Receiver<Remote>>,
    /// `--control-permission`: a client may answer a permission prompt. Off, only the keyboard can.
    pub remote_permission: bool,
    /// `--control-attach` and `--control-present` (#322): a driver session may attach, and may
    /// put a panel on the screen. Off, only the keyboard decides what is on it.
    pub remote_attach: (bool, bool),
    /// The user config file, which `/attach control save` and `/mcp save` write (#516).
    pub config_file: Option<PathBuf>,
    /// Its `[control]` table as read at start: what it switched on is said in the log.
    pub control: busfactory_core::config::Control,
    /// What a route run asks of the attachment: a check, or a stop with `runtime = "attached"`
    /// (#353). The run's `route` tool holds the other end.
    pub stops: Option<mpsc::Receiver<busfactory_core::attach::Dispatch>>,
    /// Closes a client's connection at the control socket: what `/attach revoke` sends (#474).
    pub remote_kick: Option<tokio::sync::broadcast::Sender<String>>,
    /// The pool of attached sessions the `route` tool queues its attached steps in (#479).
    pub attach_pool: Option<std::sync::Arc<busfactory_core::attach_pool::Shared>>,
    /// The Journeys of live CLIs this process owns (#800).
    pub live: Option<std::sync::Arc<busfactory_core::live::Journeys>>,
    pub ending: Option<tokio_util::sync::CancellationToken>,
}

/// Validates the driver definition `name` (at `path`, if it has a file) and says what it found.
pub type Validator = Box<dyn FnMut(&str, Option<&Path>) -> String>;
/// Starts an account operation and returns at once with the line to show while it runs. The work
/// (a provider verify can take seconds) happens on a thread of the hook's own, which reports with
/// `Msg::AccountOpDone` through the sender it is given.
pub type AccountHook = Box<dyn FnMut(AccountOp, mpsc::Sender<Msg>) -> String>;
/// Steps one message; the loop's version also tells the run's mailbox and the session writer.
pub type StepFn<'a, G> = dyn FnMut(&mut App<G>, Msg) -> Result<(), BusfactoryError> + 'a;

/// What a batch of terminal events asks of the loop besides the messages it stepped.
#[derive(Debug, Default)]
pub struct Handled {
    /// A border drag ended: the sizes are final and worth saving.
    pub layout_done: bool,
    /// Messages for `routes::follow`.
    pub follow: Vec<Msg>,
    /// Text a menu pick or a selection wants on the clipboard.
    pub copies: Vec<Clip>,
    /// What keys and clicks asked the loop to do outside the graph.
    pub jobs: Vec<Job>,
    /// What the depot screen's keys asked of its I/O task (#421).
    pub depot: Vec<crate::depot::Effect>,
    pub telemetry: Vec<crate::telemetry_screen::Effect>,
}

/// `text` for the terminal to put on the clipboard: an OSC 52 sequence, base64 inside.
pub fn osc52(text: &str) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::from("\x1b]52;c;");
    for chunk in text.as_bytes().chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |a, (i, b)| a | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ABC[(n >> (18 - 6 * i) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out.push('\x07');
    out
}

/// Leaves the alternate screen, shows the cursor, stops mouse reporting and drops raw mode. Safe
/// to call twice.
pub fn restore() {
    RESTORES.fetch_add(1, Ordering::SeqCst);
    let mut out = io::stdout();
    let _ = out.write_all(input::mouse_switch(MouseMode::Hover, MouseMode::Off).as_bytes());
    let _ = execute!(
        out,
        DisableBracketedPaste,
        LeaveAlternateScreen,
        cursor::Show
    );
    let _ = disable_raw_mode();
    let _ = out.flush();
}

/// Restores the terminal before the previous hook prints the panic, so the message is readable.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        previous(info);
    }));
}

/// Raw mode plus the alternate screen, undone on drop.
pub struct Session {
    pub term: Terminal<CrosstermBackend<Stdout>>,
}

impl Session {
    pub fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let mut out = io::stdout();
        if let Err(e) = execute!(
            out,
            EnterAlternateScreen,
            EnableBracketedPaste,
            cursor::Hide
        ) {
            restore();
            return Err(e);
        }
        Ok(Self {
            term: Terminal::new(CrosstermBackend::new(out))?,
        })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        restore();
    }
}

/// Counts `Ctrl+c` presses: the second inside the window means quit.
#[derive(Default)]
pub struct CtrlC {
    last: Option<Instant>,
}

impl CtrlC {
    pub fn press(&mut self, now: Instant) -> bool {
        let quit = self
            .last
            .is_some_and(|t| now.saturating_duration_since(t) <= QUIT_WINDOW);
        self.last = if quit { None } else { Some(now) };
        quit
    }
}

pub fn key_from_crossterm(k: event::KeyEvent) -> Option<KeyEvent> {
    use crossterm::event::{KeyCode as K, KeyModifiers as M};
    if k.kind == KeyEventKind::Release {
        return None;
    }
    let mut shift = k.modifiers.contains(M::SHIFT);
    let code = match k.code {
        K::Char(c) => KeyCode::Char(c),
        K::Enter => KeyCode::Enter,
        K::Esc => KeyCode::Esc,
        K::Tab => KeyCode::Tab,
        // Shift+Tab arrives as its own key code.
        K::BackTab => {
            shift = true;
            KeyCode::Tab
        }
        K::Backspace => KeyCode::Backspace,
        K::Up => KeyCode::Up,
        K::Down => KeyCode::Down,
        K::Left => KeyCode::Left,
        K::Right => KeyCode::Right,
        K::PageUp => KeyCode::PageUp,
        K::PageDown => KeyCode::PageDown,
        K::F(n) => KeyCode::F(n),
        _ => return None,
    };
    Some(KeyEvent {
        code,
        ctrl: k.modifiers.contains(M::CONTROL),
        alt: k.modifiers.contains(M::ALT),
        shift,
    })
}

/// Handles a batch of terminal events: each one becomes messages that are stepped before the
/// next event is looked at, so a click that follows a click sees what the first one did. Pointer
/// and prompt state change on `input` and `ui`.
#[allow(clippy::too_many_arguments)]
pub fn terminal_events<G: Graph>(
    events: Vec<Event>,
    app: &mut App<G>,
    ui: &mut Ui,
    input: &mut Input,
    ctrl_c: &mut CtrlC,
    mouse: bool,
    now: Instant,
    step: &mut StepFn<G>,
) -> Result<Handled, BusfactoryError> {
    let mut done = Handled::default();
    for ev in input::coalesce(events) {
        let cx = Context::read(&app.graph);
        let out = match ev {
            Event::Mouse(m)
                if mouse
                    && cx.keys() == Ctx::Depot
                    && m.kind != MouseEventKind::Moved
                    && !(ui.drawn.tip_more > 0 && input.pointer.tip.is_some()) =>
            {
                let code = match m.kind {
                    MouseEventKind::ScrollUp => KeyCode::Up,
                    MouseEventKind::ScrollDown => KeyCode::Down,
                    MouseEventKind::Down(MouseButton::Left) => {
                        ui.depot.click(m.column, m.row, now);
                        continue;
                    }
                    _ => continue,
                };
                let _ = ui.depot.key(KeyEvent {
                    code,
                    ctrl: false,
                    alt: false,
                    shift: false,
                });
                continue;
            }
            Event::Key(k) => {
                let Some(key) = key_from_crossterm(k) else {
                    continue;
                };
                // The attachment's own lines and its panel are the keyboard's (#322): they
                // never become a prompt, a command or a run.
                // A connect request's pop-up has the keys while it is open (#474). The prompt line
                // is not touched: what is on it stays, and it has the keys back afterwards.
                if ui.attach.waiting().is_some() && !key.ctrl {
                    match key.code {
                        KeyCode::Esc => {
                            let _ = crate::remote::keyboard("/attach deny", app, ui, now, step);
                            ui.popup_typed.clear();
                        }
                        KeyCode::Enter => {
                            let line = format!("/attach accept {}", ui.popup_typed);
                            ui.popup_note = match crate::remote::keyboard(&line, app, ui, now, step)
                            {
                                Some(Err(why)) => why,
                                _ => String::new(),
                            };
                            ui.popup_typed.clear();
                        }
                        KeyCode::Backspace => {
                            ui.popup_typed.pop();
                        }
                        KeyCode::Char(c) if ui.popup_typed.len() < 8 => ui.popup_typed.push(c),
                        _ => {}
                    }
                    continue;
                }
                // The route diagram (#518): Esc leaves it (with the panel that came with it,
                // never another client's),
                // Ctrl+O opens the lanes, PgUp and PgDn scroll. Only over the dashboard itself.
                let dashboard =
                    matches!(cx.keys(), Ctx::Prompt | Ctx::Cards | Ctx::Log | Ctx::Rail)
                        && ui.prompt.popup.is_none();
                // A pinned pane (#528) is left by /route unpin only: Esc is the menus' and the
                // prompt's, F6 gives the pane PgUp, PgDn and Ctrl+O, F7 folds it to one line.
                // A diagram shown over a pinned pane goes first (#539).
                if dashboard && key.code == KeyCode::Esc {
                    if let Some(over) = ui.over.take() {
                        ui.presented
                            .take_if(|p| over.client.as_ref() == Some(&p.client));
                        continue;
                    }
                }
                if let Some(flow) = ui.flow.as_mut().filter(|_| dashboard) {
                    let keys = !flow.pinned || (flow.focused && !flow.collapsed);
                    match key.code {
                        KeyCode::F(6) if flow.pinned => {
                            flow.focused = !flow.focused;
                            continue;
                        }
                        KeyCode::F(7) if flow.pinned => {
                            flow.collapsed = !flow.collapsed;
                            continue;
                        }
                        KeyCode::Esc if flow.pinned && flow.focused => {
                            flow.focused = false;
                            continue;
                        }
                        KeyCode::Esc if !flow.pinned => {
                            let came_with = flow.client.take();
                            ui.flow = None;
                            ui.presented
                                .take_if(|p| came_with.as_ref() == Some(&p.client));
                            continue;
                        }
                        KeyCode::Char('o') if key.ctrl && keys => {
                            flow.expanded = !flow.expanded;
                            flow.scroll = None;
                            continue;
                        }
                        KeyCode::Char('t') if key.ctrl && keys => {
                            flow.timeline = !flow.timeline;
                            flow.routing &= !flow.timeline;
                            continue;
                        }
                        KeyCode::Char('r') if key.ctrl && keys => {
                            flow.routing = !flow.routing;
                            flow.timeline &= !flow.routing;
                            flow.scroll = None;
                            continue;
                        }
                        KeyCode::PageUp | KeyCode::PageDown if keys => {
                            flow.page(key.code == KeyCode::PageDown);
                            continue;
                        }
                        _ => {}
                    }
                }
                if key.code == KeyCode::Esc && ui.presented.take().is_some() {
                    continue;
                }
                if key.code == KeyCode::Enter
                    && !key.alt
                    && (ui.prompt.text.trim_start().starts_with("/attach")
                        || ui.prompt.text.trim_start().starts_with("/mcp"))
                {
                    let line = ui.prompt.text.clone();
                    if let Some(out) = crate::remote::keyboard(&line, app, ui, now, step) {
                        let _ = ui.prompt.take();
                        ui.prompt.notice = Some(out.unwrap_or_else(|why| why));
                        continue;
                    }
                }
                // The second Ctrl+C quits, unless the first was a copy.
                if key.ctrl
                    && key.code == KeyCode::Char('c')
                    && !input.has_selection(&ui.prompt)
                    && ctrl_c.press(now)
                {
                    step(app, Msg::Command(Command::Quit { force: true }))?;
                    continue;
                }
                if cx.keys() == Ctx::Telemetry && !key.ctrl {
                    match ui.telemetry.key(key) {
                        Some(crate::telemetry_screen::Effect::Close) => {
                            step(app, Msg::Command(Command::CloseModal))?
                        }
                        Some(effect) => done.telemetry.push(effect),
                        None => {}
                    }
                    continue;
                }
                // The depot screen reads its own keys (#421); Ctrl+C keeps its meaning above.
                if cx.keys() == Ctx::Depot && !key.ctrl {
                    match ui.depot.key(key) {
                        Some(crate::depot::Effect::Close) => {
                            step(app, Msg::Command(Command::CloseModal))?
                        }
                        Some(effect) => done.depot.push(effect),
                        None => {}
                    }
                    let cleared = ui.depot.take_cleared();
                    if !cleared.is_empty() {
                        ui.depot_passengers.retain(|passenger, _| {
                            !passenger
                                .parse::<busfactory_depot_core::TicketId>()
                                .is_ok_and(|id| cleared.contains(&id))
                        });
                    }
                    continue;
                }
                input.key(key, &cx, &ui.keys, &ui.drawn, &mut ui.prompt)
            }
            Event::Mouse(m) if mouse => input.mouse(m, now, &ui.drawn, &cx, &mut ui.prompt),
            Event::Paste(text) => input.paste(&text, &cx, &mut ui.prompt),
            Event::Resize(cols, rows) => {
                step(app, Msg::Resize { cols, rows })?;
                continue;
            }
            _ => continue,
        };
        for msg in out.msgs {
            // What the route diagram answers to, once the message is stepped (#518).
            if matches!(
                msg.inner(),
                Msg::Command(Command::RouteFile(_) | Command::Route { .. })
                    | Msg::SubmitPrompt { .. }
            ) {
                done.follow.push(msg.clone());
            }
            step(app, msg)?;
        }
        done.layout_done |= out.layout_done;
        done.copies.extend(out.copy);
        done.jobs.extend(out.jobs);
    }
    sync(ui, input);
    Ok(done)
}

/// What the event layer holds that the frame draws.
pub fn sync(ui: &mut Ui, input: &Input) {
    ui.pointer = input.pointer;
    ui.filter_edit = input.filter_edit;
    ui.entry = input.entry.clone();
    ui.selection = input.selection();
    ui.copied = input.copied;
    ui.note.clone_from(&input.note);
}

/// The driver file a new definition starts from.
pub fn driver_template(name: &str) -> String {
    format!(
        "---\nname: {name}\ndescription: What {name} is for, in one line.\nrole: driver\nmodel: inherit\ntools: [read, grep, glob]\n---\n\nYou are {name}. Say what you do and how you report back.\n"
    )
}

/// The editor to open: `$VISUAL`, then `$EDITOR`, then `vi`.
pub fn editor(visual: Option<&str>, editor: Option<&str>) -> String {
    [visual, editor]
        .into_iter()
        .flatten()
        .find(|e| !e.trim().is_empty())
        .unwrap_or("vi")
        .to_owned()
}

/// What a job asked for, done. Returns the file to open in the editor when the job needs the
/// terminal for it (the loop does that, since it has to leave the alternate screen).
pub fn run_job(
    job: Job,
    drivers_dir: Option<&Path>,
    validate: &mut Option<Validator>,
    account: &mut Option<AccountHook>,
    note: &mut String,
    tx: &mpsc::Sender<Msg>,
) -> Option<PathBuf> {
    match job {
        Job::EditFile(path) => Some(path),
        Job::NewDriver(name) => {
            let Some(dir) = drivers_dir else {
                *note = "no drivers directory is set up".into();
                return None;
            };
            let valid = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            if !valid {
                *note = format!("`{name}` is not a name: letters, digits, - and _");
                return None;
            }
            let path = dir.join(format!("{name}.md"));
            if path.exists() {
                *note = format!("{} already exists", path.display());
                return Some(path);
            }
            match std::fs::create_dir_all(dir)
                .and_then(|()| std::fs::write(&path, driver_template(&name)))
            {
                Ok(()) => Some(path),
                Err(e) => {
                    *note = format!("could not write {}: {e}", path.display());
                    None
                }
            }
        }
        Job::Validate { name, path } => {
            *note = match validate {
                Some(f) => f(&name, path.as_deref()),
                None => "validation is not available here".into(),
            };
            None
        }
        Job::Account(op) => {
            *note = match account {
                Some(f) => f(op, tx.clone()),
                None => "accounts cannot be changed from here".into(),
            };
            None
        }
    }
}

/// The finished shift whose transcript is open but not in memory: its shift and store entry.
pub fn evicted_open<G: Graph>(g: &G, store: &Store) -> Option<(ShiftId, u64)> {
    let run = g
        .read_key(MODAL)
        .and_then(as_str)?
        .strip_prefix("transcript:")?
        .parse::<ShiftId>()
        .ok()?;
    let Some(Value::Handle(h)) = g.read_key(&shift_key(run, "blocks")) else {
        return None;
    };
    store.is_evicted(h.id).then_some((run, h.id))
}

/// Reads the open run's transcript back from `<runs_dir>/<run>/transcript.jsonl`, all of it, and
/// tells the graph. The loop does the same on a blocking thread, a chunk at a time.
pub fn reload_open<G: Graph>(app: &mut App<G>, runs_dir: &Path) -> Result<usize, BusfactoryError> {
    let Some((run, entry)) = evicted_open(&app.graph, &app.store) else {
        return Ok(0);
    };
    if !app.store.begin_restore(entry) {
        return Ok(0);
    }
    let path = runs_dir.join(run.to_string()).join("transcript.jsonl");
    let lines =
        busfactory_core::persist::transcript::reload(&app.store, entry, &path, usize::MAX, || {})
            .unwrap_or(0);
    app.step(Msg::Ui(UiIntent::Loaded(run)))?;
    Ok(lines)
}

/// `text` for the system clipboard, where the terminal ignored OSC 52. Whether it worked is not
/// something the caller can do anything about.
pub fn system_clipboard(text: &str) -> bool {
    arboard::Clipboard::new()
        .and_then(|mut c| c.set_text(text.to_owned()))
        .is_ok()
}

/// What a menu pick wants copied, as text. A shift's result is the last block of its transcript
/// (or what is still being written), which is what the run produced.
fn clip_text<G: Graph>(app: &App<G>, clip: &Clip) -> Option<String> {
    match clip {
        Clip::Text(t) => Some(t.clone()),
        Clip::Result(run) => {
            let Some(Value::Handle(h)) = app.graph.read_key(&shift_key(run, "blocks")) else {
                return None;
            };
            let tail = app.store.tail(h.id);
            if !tail.is_empty() {
                return Some(tail);
            }
            app.store.blocks(h.id).last().map(|b| b.text.to_string())
        }
    }
}

/// Runs the dashboard until quit. Registers the `view:` nodes, draws once, then draws only when
/// `view:dirty` names a widget, the UI state or the pointer changed, or the terminal is resized.
/// Ticks run only while `view:animating` is true, or while the rail is typing out advice.
pub async fn run<G: Graph>(mut app: App<G>, mut opts: Options) -> Result<(), BusfactoryError> {
    install_panic_hook();
    let keys = view::register(&mut app.graph, app.store.clone());
    app.keys.extend(keys);
    let mut session = Session::enter()?;
    let (tx, mut rx) = mpsc::channel(MSG_CAPACITY);
    let (ev_tx, mut ev_rx) = mpsc::channel::<Event>(256);
    let ticker = Ticker::spawn(tx.clone(), opts.hz);
    std::thread::spawn(move || {
        while let Ok(ev) = event::read() {
            if ev_tx.blocking_send(ev).is_err() {
                return;
            }
        }
    });

    let mut ui = Ui::new(opts.theme);
    ui.attach =
        busfactory_core::attach::Attachments::new(opts.remote_attach.0, opts.remote_attach.1)
            .with_traces(opts.recorded.clone());
    if let Some(pool) = opts.attach_pool.take() {
        ui.attach.set_pool(pool);
    }
    if let Some(max) = opts.control.attach_capacity_max {
        ui.attach.set_capacity_max(max.max(1));
    }
    if let Some(kick) = opts.remote_kick.take() {
        ui.attach.set_kick(kick);
    }
    if opts.remote_permission {
        // The flag or the file, so that `/attach control save` keeps what is in force.
        let _ = ui.attach.set_flag("permission", true);
    }
    ui.leadless = opts.leadless.take();
    ui.mcp.restore(&opts.control.mcp_allow);
    ui.config_file = opts.config_file.take();
    ui.keys = opts.keys;
    ui.prompt = opts.prompt;
    ui.journals = opts.journals.take();
    ui.project = opts.project.take();
    let mut user = opts.user.take().unwrap_or_else(|| Box::new(|_| {}));
    let mut writer = opts.writer.take();
    let (mut validate, mut account) = (opts.validate.take(), opts.account.take());
    let routes = opts.routes.take();
    let recorded = opts.recorded.take();
    let sessions = opts.sessions.take().map(|s| (s, tx.clone()));
    let mut input = Input::default();
    input.oauth_providers = std::mem::take(&mut opts.oauth_providers);
    let mut ctrl_c = CtrlC::default();
    let supported = input::mouse_supported(opts.term.as_deref());
    let mut mode = MouseMode::Off;
    let mut runs = opts.msgs.take();
    let baseline_file = crate::telemetry_screen::baseline_file();
    if let Some(text) = baseline_file
        .as_deref()
        .and_then(|p| std::fs::read_to_string(p).ok())
    {
        ui.telemetry.t.set_baseline_text(&text);
    }
    ui.telemetry.tick(crate::telemetry_host::now_ms());
    let mut telemetry = crate::telemetry_screen::spawn(
        crate::telemetry_screen::configured_hosts(),
        std::sync::Arc::new(crate::telemetry_host::Shell),
        crate::telemetry_screen::own_sessions(ui.project.as_deref()),
    );
    let mut depot = None;
    let mut depot_open = false;
    match opts.depot.take() {
        Some(setup) => {
            match setup.client {
                Ok(client) => depot = Some(crate::depot::spawn(client, crate::depot::REFRESH)),
                Err(why) => ui.depot.apply(crate::depot::Update::Fleet(Err(why))),
            }
            depot_open = setup.open;
        }
        None => {
            let why = busfactory_depot_core::DepotError::new(
                busfactory_depot_core::ErrorCode::CoordinatorUnavailable,
                "this session has no depot fleet set up",
            );
            ui.depot.apply(crate::depot::Update::Fleet(Err(why)));
        }
    }
    // Ages and staleness on the depot screen move with the clock, not with the graph.
    let mut depot_clock = tokio::time::interval(Duration::from_secs(1));
    let mut remote = opts.remote.take();
    let mut stops = opts.stops.take();
    // A step nobody answers ends at its deadline, so the route waiting on it is told.
    let mut attach_clock = tokio::time::interval(Duration::from_secs(1));
    let mut watch = opts.watch.take();
    let mut mem = tokio::time::interval(Duration::from_secs(busfactory_core::mem::SAMPLE_SECS));

    let size = session.term.size()?;
    let mut live = opts
        .live
        .take()
        .map(|journeys| crate::journeys::Host::new(journeys, size));
    let ending = opts.ending.take().unwrap_or_default();
    let mut live_clock = tokio::time::interval(Duration::from_millis(200));
    live_clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    app.step(Msg::Resize {
        cols: size.width,
        rows: size.height,
    })?;
    let saved = opts
        .layout_file
        .as_deref()
        .map(Layout::load)
        .unwrap_or_default();
    if let Some(w) = saved.rail {
        app.step(Msg::Ui(UiIntent::SetRailWidth(w)))?;
    }
    // Dragged sizes win; else the configured number of log rows (and its border).
    match saved.log {
        Some(h) => app.step(Msg::Ui(UiIntent::SetLogRows(h)))?,
        None if opts.log_rows != 4 => {
            app.step(Msg::Ui(UiIntent::SetLogRows(opts.log_rows.max(3) + 2)))?;
        }
        None => {}
    }
    if depot_open {
        app.step(Msg::Command(Command::OpenScreen(Screen::Depot)))?;
        if let Some(link) = &depot {
            link.set_open(true);
        }
    }
    // What the file switched on is on screen, since nobody typed it this time.
    let c = &opts.control;
    let from_file: Vec<String> = [
        ("present", c.present),
        ("attach", c.attach),
        ("permission", c.permission),
    ]
    .into_iter()
    .filter(|(_, on)| *on)
    .map(|(name, _)| name.to_owned())
    .chain(c.mcp_allow.iter().map(|cap| {
        if cap == busfactory_core::mcp_caps::EVERYTHING {
            "mcp all (every capability, also ones added later)".to_owned()
        } else {
            format!("mcp {cap}")
        }
    }))
    .collect();
    if !from_file.is_empty() {
        let said = format!(
            "config.toml [control] switched on: {}",
            from_file.join(", ")
        );
        step_written(
            &mut app,
            &mut writer,
            Msg::Client {
                name: "config".into(),
                event: ClientEvent::Note(said),
            },
        )?;
    }
    ui.depot.tick(crate::depot::now_ms());
    ui.note_commit(&app.graph);
    ui.draw(&mut session.term, &app.graph)?;
    loop {
        let mut done = Handled::default();
        let tip_due = input.tip_due(Instant::now());
        let tip_timer = async {
            match tip_due {
                Some(d) => tokio::time::sleep(d).await,
                None => std::future::pending().await,
            }
        };
        let next_shift = async {
            match runs.as_mut() {
                Some(r) => r.recv().await,
                None => std::future::pending().await,
            }
        };
        let sample = async {
            match opts.mem {
                Some(_) => mem.tick().await,
                None => std::future::pending().await,
            }
        };
        let next_remote = async {
            match remote.as_mut() {
                Some(r) => r.recv().await,
                None => std::future::pending().await,
            }
        };
        let next_stop = async {
            match stops.as_mut() {
                Some(r) => r.recv().await,
                None => std::future::pending().await,
            }
        };
        let ticking = opts.remote_attach.0 || ui.attach.attach_on();
        let attach_tick = async {
            if ticking {
                attach_clock.tick().await;
            } else {
                std::future::pending().await
            }
        };
        let live_on = live.is_some();
        let next_live = async {
            match live.as_mut() {
                Some(l) => l.heard().await,
                None => std::future::pending().await,
            }
        };
        let live_tick = async {
            if live_on {
                live_clock.tick().await;
            } else {
                std::future::pending().await
            }
        };
        let on_depot = Context::read(&app.graph).keys() == Ctx::Depot;
        let next_depot = async {
            match depot.as_mut() {
                Some(link) => link.updates.recv().await,
                None => std::future::pending().await,
            }
        };
        let depot_tick = async {
            if on_depot {
                depot_clock.tick().await;
            } else {
                std::future::pending().await
            }
        };
        tokio::select! {
            () = ui.flow_due() => {
                if let Some(said) = ui.refresh_flow() {
                    ui.prompt.notice = Some(said);
                }
            }
            Some(u) = telemetry.updates.recv() => {
                ui.telemetry.tick(crate::telemetry_host::now_ms());
                ui.telemetry.apply(u);
                if let Some(file) = &baseline_file {
                    if let Some(parent) = file.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let _ = std::fs::write(file, ui.telemetry.t.baseline_text());
                }
            }
            Some(u) = next_depot => {
                ui.depot.tick(crate::depot::now_ms());
                ui.depot.apply(u);
            }
            _ = depot_tick => {}
            Some(event) = next_live => {
                ui.tabs.apply(&event);
                ui.tabs_rev += 1;
            }
            () = live_tick => {
                if let Some(l) = live.as_mut() {
                    let idle = ui.tabs.is_empty();
                    let mut refused = std::collections::BTreeMap::new();
                    for begun in ui.leadless.iter().flat_map(|(tool, _)| tool.leadless_journeys()) {
                        match (begun.resumes, begun.error) {
                            (Some(id), Some(why)) => drop(refused.insert(id, why)),
                            (Some(id), None) => drop(refused.remove(&id)),
                            (None, _) => {}
                        }
                    }
                    ui.tabs.set_refused(refused);
                    l.look(&mut ui.tabs, ui.journals.as_deref(), ui.project.as_deref());
                    ui.tabs_rev += u64::from(!idle || !ui.tabs.is_empty());
                }
            }
            Some(m) = rx.recv() => {
                input.observe(&m);
                step_written(&mut app, &mut writer, m)?;
            }
            Some(m) = next_shift => {
                if let Some(f) = watch.as_mut() {
                    f(&m);
                }
                step_written(&mut app, &mut writer, m)?;
            }
            Some(r) = next_remote => {
                let mut step = |app: &mut App<G>, m: Msg| step_user(app, m, &mut user, routes.as_ref(), recorded.as_deref(), sessions.as_ref(), &mut writer);
                crate::remote::handle(&mut app, &mut ui, r, opts.remote_permission, &mut step)?;
                for entry in ui.take_depot_registered() {
                    match &depot {
                        Some(link) => link.register(entry),
                        None => ui.depot.apply(crate::depot::Update::Registered(entry)),
                    }
                }
            }
            Some(ask) = next_stop => {
                let mut step = |app: &mut App<G>, m: Msg| step_user(app, m, &mut user, routes.as_ref(), recorded.as_deref(), sessions.as_ref(), &mut writer);
                crate::remote::route_stop(&mut app, &mut ui, ask, &mut step)?;
            }
            () = attach_tick => {
                let mut step = |app: &mut App<G>, m: Msg| step_user(app, m, &mut user, routes.as_ref(), recorded.as_deref(), sessions.as_ref(), &mut writer);
                crate::remote::settle(&mut app, &mut ui, &mut step)?;
            }
            Some(first) = ev_rx.recv() => {
                // Everything that piled up while the last frame drew is one batch.
                let mut batch = vec![first];
                while batch.len() < 256 {
                    let Ok(e) = ev_rx.try_recv() else { break };
                    batch.push(e);
                }
                if let Some(l) = live.as_mut() {
                    let leadless = ui.leadless.clone();
                    let mut decide = |action: &crate::journeys::Action| match (&leadless, action) {
                        (Some((tool, stop)), crate::journeys::Action::CarryOn { journey }) => {
                            tool.carry_on(*journey, stop).map(|_| ())
                        }
                        (Some((tool, _)), crate::journeys::Action::Discard { journey }) => {
                            tool.discard(*journey)
                        }
                        _ => Err("this session has no route scheduler".to_owned()),
                    };
                    batch = l.take(batch, &mut ui.tabs, &mut decide);
                    ui.tabs_rev += 1;
                }
                let mut step = |app: &mut App<G>, m: Msg| step_user(app, m, &mut user, routes.as_ref(), recorded.as_deref(), sessions.as_ref(), &mut writer);
                done = terminal_events(
                    batch, &mut app, &mut ui, &mut input, &mut ctrl_c, opts.mouse, Instant::now(), &mut step,
                )?;
            }
            () = ending.cancelled() => {}
            () = tip_timer => {}
            _ = sample => {
                if let Some(mib) = opts.mem.and_then(|f| f()) {
                    app.step(Msg::Ui(UiIntent::Mem(mib)))?;
                }
            }
            else => break,
        }
        for m in done.follow.drain(..) {
            crate::routes::follow(&m, &mut ui, &app, routes.as_ref());
        }
        // A tooltip comes up once the pointer has rested long enough.
        input.settle(Instant::now());
        for clip in &done.copies {
            if let Some(text) = clip_text(&app, clip) {
                let mut out = io::stdout();
                out.write_all(osc52(&text).as_bytes())?;
                out.flush()?;
                // Terminals that ignore OSC 52 get the system clipboard as well.
                system_clipboard(&text);
            }
        }
        for job in done.jobs.drain(..) {
            let file = run_job(
                job,
                opts.drivers_dir.as_deref(),
                &mut validate,
                &mut account,
                &mut input.note,
                &tx,
            );
            if let Some(path) = file {
                if let Err(e) = edit_file(&mut session, &path) {
                    input.note = format!("could not run the editor: {e}");
                }
                mode = MouseMode::Off;
            }
        }
        // A finished run's transcript that is open streams back from disk, a chunk at a time.
        if let (Some(dir), Some((run, entry))) =
            (opts.runs_dir.as_ref(), evicted_open(&app.graph, &app.store))
        {
            if app.store.begin_restore(entry) {
                let (store, tx, path) = (
                    app.store.clone(),
                    tx.clone(),
                    dir.join(run.to_string()).join("transcript.jsonl"),
                );
                tokio::task::spawn_blocking(move || {
                    let _ = busfactory_core::persist::transcript::reload(
                        &store,
                        entry,
                        &path,
                        400,
                        || {
                            let _ = tx.blocking_send(Msg::Ui(UiIntent::Loaded(run)));
                        },
                    );
                });
            }
        }
        sync(&mut ui, &input);
        ui.telemetry.tick(crate::telemetry_host::now_ms());
        for effect in done.telemetry.drain(..) {
            telemetry.send(effect);
        }
        ui.depot.tick(crate::depot::now_ms());
        if let Some(link) = &depot {
            link.set_open(Context::read(&app.graph).keys() == Ctx::Depot);
            for effect in done.depot.drain(..) {
                link.send(effect);
            }
        }
        if let Some(key) = view::ensure_lines(&mut app.graph) {
            app.keys.push(key);
        }
        ui.note_commit(&app.graph);
        let typing = app
            .graph
            .read_key(view::RAIL)
            .is_some_and(view::rail_typing);
        let animating = typing || matches!(app.graph.read_key(ANIMATING), Some(Value::Bool(true)));
        // The prompt's cursor blinks on the tick counter, so ticks also run while it has focus;
        // the frame is only drawn again when the blink changes, unless something animates.
        ui.animating = animating;
        let blinking = app
            .graph
            .read_key(busfactory_core::state::FOCUS)
            .and_then(as_str)
            == Some("input");
        ticker.set_animating(animating || blinking);
        ui.draw(&mut session.term, &app.graph)?;
        // Move events are only asked for while something on this frame reacts to hover.
        let want = input::mouse_mode(opts.mouse, supported, ui.drawn.hits.hoverable());
        if want != mode {
            let mut out = io::stdout();
            out.write_all(input::mouse_switch(mode, want).as_bytes())?;
            out.flush()?;
            mode = want;
        }
        if done.layout_done {
            if let Some(file) = &opts.layout_file {
                // A failed save is not worth interrupting the session for.
                let _ = Chrome::read(&app.graph).layout.save(file);
            }
        }
        if ui.tabs.quit_agreed() || ending.is_cancelled() {
            break;
        }
        if app.should_quit() {
            if !ui.tabs.ask_to_quit() {
                break;
            }
            app.stay()?;
            ui.tabs_rev += 1;
            ui.draw(&mut session.term, &app.graph)?;
        }
    }
    if let Some(w) = writer.as_mut() {
        w.finish(&mut app)?;
    }
    Ok(())
}

/// Steps what a key or a client of the control socket sent: the run's mailbox hears it (through
/// `user`), a route file command is answered with what the files say, a `/runs` command with
/// what the recorded runs say, and the writer records it. A client's message arrives in `Msg::Via`
/// and is handled as the message it carries.
fn step_user<G: Graph>(
    app: &mut App<G>,
    m: Msg,
    user: &mut dyn FnMut(&Msg),
    routes: Option<&crate::routes::RouteFiles>,
    recorded: Option<&std::path::Path>,
    sessions: Option<&(crate::sessions::Setup, mpsc::Sender<Msg>)>,
    writer: &mut Option<SessionWriter>,
) -> Result<(), BusfactoryError> {
    user(m.inner());
    let answer = match (m.inner(), routes, recorded) {
        (Msg::Command(Command::RouteFile(op)), Some(files), _) => {
            crate::routes::apply(op, app, files, std::time::SystemTime::now())
        }
        (Msg::Command(Command::Runs(q)), _, Some(root)) => crate::runs::apply(q, root),
        // The CLI call runs on a thread of its own; its text comes back as messages.
        #[cfg(unix)]
        (Msg::Command(Command::Sessions(q)), _, _) => {
            if let Some((setup, tx)) = sessions {
                crate::sessions::spawn(
                    q,
                    setup,
                    std::sync::Arc::new(busfactory_tap::agents::run_agents_json),
                    tx.clone(),
                );
            }
            Vec::new()
        }
        #[cfg(not(unix))]
        (Msg::Command(Command::Sessions(_)), _, _) => {
            let _ = sessions;
            vec![Msg::IoError {
                context: "/sessions and /tap need Unix file ownership and sockets, which this platform does not have".into(),
                error: String::new(),
            }]
        }
        _ => Vec::new(),
    };
    step_written(app, writer, m)?;
    answer
        .into_iter()
        .try_for_each(|a| step_written(app, writer, a))
}

/// Steps one message from outside the loop, and has the writer record it and what it did.
fn step_written<G: Graph>(
    app: &mut App<G>,
    writer: &mut Option<SessionWriter>,
    m: Msg,
) -> Result<(), BusfactoryError> {
    let Some(w) = writer.as_mut() else {
        return app.step(m);
    };
    let at = std::time::SystemTime::now();
    w.msg(&m, at)?;
    // The first message of a run is its task.
    if let Msg::ShiftStarted { shift: run, .. } = &m {
        app.step(m.clone())?;
        let prompt = app
            .graph
            .read_key(&shift_key(run, "meta"))
            .and_then(|meta| get(meta, "prompt"))
            .cloned();
        let text = match prompt {
            Some(Value::Handle(h)) => app.store.text(&h).map(|t| t.to_string()),
            Some(v) => as_str(&v).map(str::to_owned),
            None => None,
        };
        // A run a client of `busfactory mcp` started says so in its transcript too.
        let client = app
            .graph
            .read_key(&shift_key(run, "meta"))
            .and_then(|meta| get(meta, "client"))
            .and_then(as_str)
            .map(str::to_owned);
        if let Some(t) = text.filter(|t| !t.is_empty()) {
            w.prompt(*run, at, &t, client.as_deref())?;
        }
    } else {
        app.step(m)?;
    }
    w.after_step(app)
}

/// Runs `$VISUAL` or `$EDITOR` on `path` with the terminal handed over, then takes it back.
fn edit_file(session: &mut Session, path: &Path) -> io::Result<()> {
    let mut out = io::stdout();
    execute!(
        out,
        DisableBracketedPaste,
        LeaveAlternateScreen,
        cursor::Show
    )?;
    out.write_all(input::mouse_switch(MouseMode::Hover, MouseMode::Off).as_bytes())?;
    disable_raw_mode()?;
    let cmd = editor(
        std::env::var("VISUAL").ok().as_deref(),
        std::env::var("EDITOR").ok().as_deref(),
    );
    let mut parts = cmd.split_whitespace();
    let ran = parts.next().map(|prog| {
        std::process::Command::new(prog)
            .args(parts)
            .arg(path)
            .status()
    });
    enable_raw_mode()?;
    execute!(
        out,
        EnterAlternateScreen,
        EnableBracketedPaste,
        cursor::Hide
    )?;
    session.term.clear()?;
    ran.transpose().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clipboard_sequence_is_osc_52_with_standard_base64() {
        // Every remainder of the 3-byte groups: none, two bytes short, one byte short.
        for (text, b64) in [
            ("", ""),
            ("a", "YQ=="),
            ("ab", "YWI="),
            ("abc", "YWJj"),
            ("hello", "aGVsbG8="),
            ("01HF7YAT", "MDFIRjdZQVQ="),
        ] {
            assert_eq!(osc52(text), format!("\x1b]52;c;{b64}\x07"), "{text:?}");
        }
    }

    #[test]
    fn second_ctrl_c_inside_two_seconds_quits() {
        let mut c = CtrlC::default();
        let t = Instant::now();
        assert!(!c.press(t));
        assert!(c.press(t + Duration::from_millis(1900)));
        // The pair is spent: the next press starts a new window.
        assert!(!c.press(t + Duration::from_millis(2000)));
    }

    #[test]
    fn a_slow_second_ctrl_c_does_not_quit() {
        let mut c = CtrlC::default();
        let t = Instant::now();
        assert!(!c.press(t));
        assert!(!c.press(t + Duration::from_millis(2100)));
        assert!(c.press(t + Duration::from_millis(3000)));
    }

    #[test]
    fn the_panic_hook_restores_the_terminal() {
        install_panic_hook();
        let before = RESTORES.load(Ordering::SeqCst);
        let r = std::panic::catch_unwind(|| panic!("boom"));
        assert!(r.is_err());
        assert!(RESTORES.load(Ordering::SeqCst) > before);
    }

    #[test]
    fn keys_convert_and_releases_are_dropped() {
        use crossterm::event::{KeyCode as K, KeyEventState, KeyModifiers};
        let mut k = event::KeyEvent::new(K::Char('c'), KeyModifiers::CONTROL);
        let got = key_from_crossterm(k).unwrap();
        assert!(got.ctrl && got.code == KeyCode::Char('c'));
        k.kind = KeyEventKind::Release;
        k.state = KeyEventState::NONE;
        assert!(key_from_crossterm(k).is_none());
    }

    #[test]
    fn back_tab_is_shift_tab() {
        use crossterm::event::{KeyCode as K, KeyModifiers};
        let got =
            key_from_crossterm(event::KeyEvent::new(K::BackTab, KeyModifiers::SHIFT)).unwrap();
        assert_eq!((got.code, got.shift), (KeyCode::Tab, true));
        let plain = key_from_crossterm(event::KeyEvent::new(K::Tab, KeyModifiers::NONE)).unwrap();
        assert!(!plain.shift);
    }
}
