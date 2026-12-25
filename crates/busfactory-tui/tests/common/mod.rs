#![allow(dead_code)]
//! A dashboard on a `TestBackend` driven by synthetic terminal events: what the real loop does,
//! minus the tty. Each event goes through the event layer, its messages are stepped, and the
//! frame is drawn again.

use std::time::{Duration, Instant};

use busfactory_core::state::value::as_i64;
use busfactory_core::{App, Msg};
use busfactory_graph::mini::MiniGraph;
use busfactory_graph::Graph;
use busfactory_testkit::tui::{frame_of, Frame};
use busfactory_tui::app::key_from_crossterm;
use busfactory_tui::hit::HitId;
use busfactory_tui::input::{Clip, Context, Input, Out};
use busfactory_tui::{Theme, Ui};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::backend::TestBackend;
use ratatui::buffer::Cell;
use ratatui::Terminal;

pub const LEFT: MouseButton = MouseButton::Left;

pub struct Rig {
    pub app: App<MiniGraph>,
    pub term: Terminal<TestBackend>,
    pub ui: Ui,
    pub input: Input,
    pub now: Instant,
    pub layout_done: bool,
    /// What menu picks asked to be copied.
    pub copied: Vec<Clip>,
    /// What keys and clicks asked the loop to do outside the graph.
    pub jobs: Vec<busfactory_tui::input::Job>,
}

impl Rig {
    pub fn new(mut app: App<MiniGraph>, size: (u16, u16), theme: Theme) -> Self {
        app.step(Msg::Resize {
            cols: size.0,
            rows: size.1,
        })
        .unwrap();
        let mut rig = Self {
            app,
            term: Terminal::new(TestBackend::new(size.0, size.1)).unwrap(),
            ui: Ui::new(theme),
            input: Input::default(),
            now: Instant::now(),
            layout_done: false,
            copied: Vec::new(),
            jobs: Vec::new(),
        };
        rig.settle();
        rig
    }

    pub fn resize(&mut self, size: (u16, u16)) {
        self.app
            .step(Msg::Resize {
                cols: size.0,
                rows: size.1,
            })
            .unwrap();
        self.term.backend_mut().resize(size.0, size.1);
        self.settle();
    }

    /// What the loop does after every step: tell the UI about pointer state and the commit, draw.
    pub fn settle(&mut self) {
        self.input.settle(self.now);
        busfactory_tui::app::sync(&mut self.ui, &self.input);
        busfactory_tui::view::ensure_lines(&mut self.app.graph);
        self.ui.note_commit(&self.app.graph);
        self.ui.draw(&mut self.term, &self.app.graph).unwrap();
    }

    fn apply(&mut self, out: Out) -> Vec<Msg> {
        for m in out.msgs.iter().cloned() {
            self.app.step(m).unwrap();
        }
        self.layout_done |= out.layout_done;
        self.copied.extend(out.copy);
        self.jobs.extend(out.jobs);
        self.settle();
        out.msgs
    }

    /// Lets `ms` pass with the pointer still, and draws what that brings (a tooltip).
    pub fn advance(&mut self, ms: u64) {
        self.now += Duration::from_millis(ms);
        self.settle();
    }

    pub fn right_down(&mut self, col: u16, row: u16) -> Vec<Msg> {
        self.mouse(MouseEventKind::Down(MouseButton::Right), col, row)
    }

    pub fn mouse_with(
        &mut self,
        kind: MouseEventKind,
        col: u16,
        row: u16,
        mods: KeyModifiers,
    ) -> Vec<Msg> {
        let cx = Context::read(&self.app.graph);
        let ev = MouseEvent {
            kind,
            column: col,
            row,
            modifiers: mods,
        };
        let out = self
            .input
            .mouse(ev, self.now, &self.ui.drawn, &cx, &mut self.ui.prompt);
        self.apply(out)
    }

    pub fn mouse(&mut self, kind: MouseEventKind, col: u16, row: u16) -> Vec<Msg> {
        self.mouse_with(kind, col, row, KeyModifiers::NONE)
    }

    pub fn down(&mut self, col: u16, row: u16) -> Vec<Msg> {
        self.mouse(MouseEventKind::Down(LEFT), col, row)
    }

    pub fn up(&mut self, col: u16, row: u16) -> Vec<Msg> {
        self.mouse(MouseEventKind::Up(LEFT), col, row)
    }

    pub fn drag(&mut self, col: u16, row: u16) -> Vec<Msg> {
        self.mouse(MouseEventKind::Drag(LEFT), col, row)
    }

    pub fn hover(&mut self, col: u16, row: u16) -> Vec<Msg> {
        self.mouse(MouseEventKind::Moved, col, row)
    }

    pub fn key_with(&mut self, code: KeyCode, mods: KeyModifiers) -> Vec<Msg> {
        let ev = key_from_crossterm(KeyEvent::new(code, mods)).unwrap();
        let cx = Context::read(&self.app.graph);
        let out = self
            .input
            .key(ev, &cx, &self.ui.keys, &self.ui.drawn, &mut self.ui.prompt);
        self.apply(out)
    }

    pub fn paste(&mut self, text: &str) -> Vec<Msg> {
        let cx = Context::read(&self.app.graph);
        let out = self.input.paste(text, &cx, &mut self.ui.prompt);
        self.apply(out)
    }

    /// Types `text` as key presses.
    pub fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.press(c);
        }
    }

    pub fn key(&mut self, code: KeyCode) -> Vec<Msg> {
        self.key_with(code, KeyModifiers::NONE)
    }

    pub fn press(&mut self, c: char) -> Vec<Msg> {
        let mods = if c.is_uppercase() {
            KeyModifiers::SHIFT
        } else {
            KeyModifiers::NONE
        };
        self.key_with(KeyCode::Char(c), mods)
    }

    /// The middle of a region of the last frame.
    pub fn centre(&self, id: HitId) -> (u16, u16) {
        let r = self
            .ui
            .drawn
            .hits
            .find(id)
            .unwrap_or_else(|| panic!("{id:?} was not drawn"))
            .rect;
        (r.x + r.width / 2, r.y + r.height / 2)
    }

    /// A press and release on a region. Returns the press's messages.
    pub fn click(&mut self, id: HitId) -> Vec<Msg> {
        let (c, r) = self.centre(id);
        let msgs = self.down(c, r);
        self.up(c, r);
        msgs
    }

    pub fn frame(&self) -> Frame {
        frame_of(self.term.backend().buffer())
    }

    pub fn cell(&self, x: u16, y: u16) -> Cell {
        self.term.backend().buffer()[(x, y)].clone()
    }

    pub fn int(&self, key: &str) -> Option<i64> {
        self.app.graph.read_key(key).and_then(as_i64)
    }

    pub fn text(&self) -> String {
        self.frame().text
    }
}

/// `Msg`s as their Debug text, which is how the tests compare them.
pub fn names(msgs: &[Msg]) -> Vec<String> {
    msgs.iter().map(|m| format!("{m:?}")).collect()
}

// ---- C1.2: sessions built for the widget tests ----------------------------------------------

use busfactory_core::{Command, Isolation, Role};
use busfactory_graph::Value;
use busfactory_testkit::tui::{poke, shift_id, start, NOW};
use ratatui::layout::Rect;

/// A session with the views registered, the navigator named `jev`, and a lead, but no drivers.
pub fn session() -> App<MiniGraph> {
    let mut app = App::new(MiniGraph::new(), || NOW);
    let keys = busfactory_tui::register(&mut app.graph, app.store.clone());
    app.keys.extend(keys);
    app.set_session_view(
        Some("--model sonnet"),
        (Some("opus 5.5"), true),
        (Some("jev"), true),
    )
    .unwrap();
    app.step(Msg::SubmitPrompt {
        text: "edits + runs tests".into(),
    })
    .unwrap();
    start(&mut app, 1, "lead", Role::Lead, "Sonnet 5.5");
    app
}

/// Driver `seq` (2 and up, in order) with its task, progress and status word.
pub fn driver(
    app: &mut App<MiniGraph>,
    seq: u128,
    driver: &str,
    task: &str,
    progress: Option<f64>,
    status: &str,
) {
    app.step(Msg::Command(Command::AssignDriver {
        driver: driver.parse().unwrap(),
        prompt: task.into(),
        background: false,
        isolation: Isolation::None,
        parent: None,
        shift: None,
        model: None,
        account: None,
    }))
    .unwrap();
    start(app, seq, driver, Role::Driver, "Haiku 5.5");
    if let Some(p) = progress {
        poke(
            app,
            &format!("model:shift:{}:progress", shift_id(seq)),
            Value::F64(p),
        );
    }
    poke(
        app,
        &format!("model:shift:{}:status", shift_id(seq)),
        Value::Str(status.into()),
    );
}

pub fn ticks(app: &mut App<MiniGraph>, n: u32) {
    for _ in 0..n {
        app.step(Msg::Tick).unwrap();
    }
}

/// One more key of the shift's meta, e.g. `effort`.
pub fn meta(app: &mut App<MiniGraph>, seq: u128, key: &str, v: Value) {
    let node = format!("model:shift:{}:meta", shift_id(seq));
    let old = app.graph.read_key(&node).unwrap().clone();
    poke(
        app,
        &node,
        busfactory_core::state::value::with(&old, key, v),
    );
}

/// A log row as the reducer would write it, for the lines the spec shows.
pub fn log_row(
    app: &mut App<MiniGraph>,
    at: u64,
    actor: &str,
    text: &str,
    extra: Vec<(&str, Value)>,
) {
    use busfactory_core::state::value::{map_of, n, s};
    let mut fields = vec![
        ("at", n(at)),
        ("level", s("info")),
        ("actor", s(actor)),
        ("shift", Value::Null),
        ("text", s(text)),
    ];
    fields.extend(extra);
    let h = app.store.log_push(map_of(fields));
    poke(app, "model:log", Value::Handle(h));
}

impl Rig {
    /// Where `needle` first appears in the frame, as (column, row).
    pub fn find(&self, needle: &str) -> Option<(u16, u16)> {
        let n: Vec<char> = needle.chars().collect();
        for (y, line) in self.text().lines().enumerate() {
            let cs: Vec<char> = line.chars().collect();
            if let Some(x) = cs.windows(n.len()).position(|w| w == n.as_slice()) {
                return Some((x as u16, y as u16));
            }
        }
        None
    }

    /// The cell where `needle` starts.
    pub fn cell_of(&self, needle: &str) -> Cell {
        let (x, y) = self
            .find(needle)
            .unwrap_or_else(|| panic!("`{needle}` is not on screen:\n{}", self.text()));
        self.cell(x, y)
    }

    pub fn rect(&self, id: HitId) -> Rect {
        self.ui
            .drawn
            .hits
            .find(id)
            .unwrap_or_else(|| panic!("{id:?} was not drawn"))
            .rect
    }
}

/// The part of a frame inside `area`: its text rows, and the style runs of those rows cut to it.
pub fn crop(frame: &Frame, area: Rect) -> (String, String) {
    let (x0, x1) = (usize::from(area.x), usize::from(area.right()));
    let text: String = frame
        .text
        .lines()
        .enumerate()
        .filter(|(y, _)| (area.y..area.bottom()).contains(&(*y as u16)))
        .map(|(_, l)| {
            format!(
                "{}\n",
                l.chars()
                    .skip(x0)
                    .take(x1 - x0)
                    .collect::<String>()
                    .trim_end()
            )
        })
        .collect();
    let mut styles = String::new();
    for line in frame.styles.lines() {
        let (row, rest) = line.split_at(2);
        let y: u16 = row.parse().unwrap();
        if !(area.y..area.bottom()).contains(&y) {
            continue;
        }
        let rest = rest.trim_start();
        let (span, style) = rest.split_once(' ').unwrap();
        let (a, b) = span.split_once("..").unwrap();
        let (a, b) = (
            a.parse::<usize>().unwrap().max(x0),
            b.parse::<usize>().unwrap().min(x1),
        );
        if a < b {
            styles.push_str(&format!(
                "{:02} {:02}..{:02} {style}\n",
                y - area.y,
                a - x0,
                b - x0
            ));
        }
    }
    (text, styles)
}

/// Compares a cropped frame with `tests/snapshots/<name>.txt` and `<name>.styles.txt`.
pub fn assert_crop(frame: &Frame, area: Rect, name: &str, styles: bool) {
    let (text, st) = crop(frame, area);
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/snapshots");
    busfactory_testkit::tui::check_snapshot(dir, name, ".txt", &text);
    if styles {
        busfactory_testkit::tui::check_snapshot(dir, name, ".styles.txt", &st);
    }
}

// ---- C1.3 -----------------------------------------------------------------------------------

use busfactory_core::{
    DefSource, DriverDef, PermissionId, PermissionRequest, Scope, ShiftResult, ShiftStatus,
    ToolCall, ToolCallId, ToolResult, Usage,
};

pub fn call_id(n: u128) -> ToolCallId {
    ToolCallId(ulid::Ulid::from_parts(NOW, n))
}

pub fn text_stream(app: &mut App<MiniGraph>, seq: u128, text: &str) {
    app.step(Msg::Stream {
        shift: shift_id(seq),
        chunks: vec![busfactory_provider::StreamChunk::TextDelta(text.into())],
    })
    .unwrap();
}

/// A tool call that ran `ms` and returned `content`.
pub fn tool_call(
    app: &mut App<MiniGraph>,
    seq: u128,
    n: u128,
    name: &str,
    input: serde_json::Value,
    ms: u64,
    content: &str,
) {
    app.step(Msg::ToolCallRequested {
        shift: shift_id(seq),
        call: ToolCall {
            id: call_id(n),
            name: name.into(),
            input,
            needs_permission: false,
        },
    })
    .unwrap();
    app.step(Msg::ToolCallFinished {
        shift: shift_id(seq),
        call_id: call_id(n),
        result: ToolResult {
            content: content.into(),
            ..Default::default()
        },
        duration: Duration::from_millis(ms),
    })
    .unwrap();
}

/// The lead with some talk, one `bash` call, a compaction and more talk, its transcript open.
pub fn tool_app() -> App<MiniGraph> {
    let mut app = session();
    text_stream(&mut app, 1, "I'll run the tests first.");
    tool_call(
        &mut app,
        1,
        1,
        "bash",
        serde_json::json!({"command": "cargo test"}),
        1200,
        &format!("running 4 tests\ntest result: ok\n{}", "x".repeat(4000)),
    );
    text_stream(&mut app, 1, "All green. Compacting before the next step.");
    app.step(Msg::Compacted {
        shift: shift_id(1),
        pre_tokens: 167_000,
    })
    .unwrap();
    text_stream(&mut app, 1, "Done.");
    app.step(Msg::Command(Command::OpenTranscript(shift_id(1))))
        .unwrap();
    app
}

pub fn finish(app: &mut App<MiniGraph>, seq: u128, status: ShiftStatus) {
    app.step(Msg::ShiftFinished {
        shift: shift_id(seq),
        result: ShiftResult {
            shift_id: shift_id(seq),
            driver: "driver".parse().unwrap(),
            status,
            turns: 1,
            usage: Usage::default(),
            summary: "done".into(),
            summary_file: None,
            duration: Duration::from_secs(1),
            error: None,
            worktree: None,
            verified: false,
        },
    })
    .unwrap();
}

pub fn fail(app: &mut App<MiniGraph>, seq: u128, retryable: bool) {
    app.step(Msg::ShiftFailed {
        shift: shift_id(seq),
        error: busfactory_core::ShiftError {
            kind: busfactory_core::ShiftErrorKind::Provider,
            message: "rate limited".into(),
            retryable,
        },
    })
    .unwrap();
}

pub fn ask(
    app: &mut App<MiniGraph>,
    seq: u128,
    driver: &str,
    n: u128,
    summary: &str,
) -> PermissionId {
    let id = PermissionId::new();
    app.step(Msg::PermissionNeeded {
        request: PermissionRequest {
            id,
            driver: driver.parse().unwrap(),
            shift: shift_id(seq),
            call: call_id(n),
            tool: "bash".into(),
            summary: summary.into(),
        },
    })
    .unwrap();
    id
}

pub fn defs(names: &[&str]) -> Vec<DriverDef> {
    names
        .iter()
        .map(|n| {
            let src = format!("---\nname: {n}\ndescription: the {n} driver\nrole: driver\nmodel: haiku\ntools: [read, grep]\n---\nYou are {n}. Map the repo and report.\nSecond line.\n");
            let source = DefSource { path: Some(format!("/p/.busfactory/drivers/{n}.md").into()), scope: Scope::Project };
            busfactory_core::driver::def::parse(&src, source).unwrap().0
        })
        .collect()
}

pub fn with_drivers(app: &mut App<MiniGraph>, names: &[&str]) {
    app.step(Msg::DriversReloaded {
        defs: defs(names),
        warnings: vec![],
    })
    .unwrap();
}

pub fn modal(r: &Rig) -> Option<String> {
    r.app
        .graph
        .read_key("ctrl:modal")
        .and_then(busfactory_core::state::value::as_str)
        .map(str::to_owned)
}
