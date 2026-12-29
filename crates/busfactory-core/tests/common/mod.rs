#![allow(dead_code)]

use std::time::Duration;

use busfactory_core::state::reduce::Env;
use busfactory_core::state::value::s;
use busfactory_core::*;
use busfactory_graph::mini::MiniGraph;
use busfactory_graph::{Graph, NodeKey, Value};
use busfactory_provider::StreamChunk;
use ulid::Ulid;

pub const NOW: u64 = 1_700_000_000_000;
/// Planted in every text field of every sample message; it must never reach `model:last_msg`.
pub const SENTINEL: &str = "SECRET-SENTINEL-7731";

pub type A = App<MiniGraph>;

pub const ALL_NAMES: [&str; 33] = [
    "Key",
    "Mouse",
    "Ui",
    "Resize",
    "Tick",
    "SubmitPrompt",
    "Command",
    "ShiftStarted",
    "Stream",
    "ToolCallRequested",
    "ToolCallFinished",
    "PermissionNeeded",
    "PermissionDecided",
    "ShiftFinished",
    "ShiftFailed",
    "UsageUpdate",
    "HookFired",
    "NavigatorAnswered",
    "InstructorSpoke",
    "CheckpointHit",
    "Compacted",
    "TransferWritten",
    "DriversReloaded",
    "Said",
    "AccountsReloaded",
    "AccountOpDone",
    "AccountPrompt",
    "IoError",
    "Shutdown",
    "ModelSwitched",
    "ShiftSwitched",
    "RoutesLoaded",
    "Persisted",
];

pub fn env() -> Env {
    Env {
        now_ms: NOW,
        ticks_dropped: 0,
    }
}

/// An app whose clock already reads `NOW`, so the clock write drops out of write sets.
pub fn app() -> A {
    let mut a = App::new(MiniGraph::new(), || NOW);
    a.step(Msg::Key(KeyEvent {
        code: KeyCode::Enter,
        ctrl: false,
        alt: false,
        shift: false,
    }))
    .unwrap();
    a
}

pub fn rid(n: u128) -> ShiftId {
    ShiftId(Ulid::from_parts(1, n))
}

pub const R: fn() -> ShiftId = || rid(1);
pub fn perm() -> PermissionId {
    PermissionId(Ulid::from_parts(1, 2))
}
pub fn call() -> ToolCallId {
    ToolCallId(Ulid::from_parts(1, 3))
}
/// The id the first `AssignDriver` of a fresh app gets.
pub fn first_delegated() -> ShiftId {
    ShiftId(Ulid::from_parts(NOW, 1))
}

pub fn poke(a: &mut A, key: &str, v: Value) {
    let n = a.graph.node(key).unwrap();
    a.graph.commit("poke", &[(n, v)]).unwrap();
}

pub fn started(shift: ShiftId) -> Msg {
    Msg::ShiftStarted {
        shift,
        driver: "driver".parse().unwrap(),
        role: Role::Driver,
        parent: None,
        model: ModelId("m".into()),
        account: AccountName("acct".into()),
    }
}

pub fn text_stream(shift: ShiftId, t: &str) -> Msg {
    Msg::Stream {
        shift,
        chunks: vec![StreamChunk::TextDelta(t.into())],
    }
}

pub fn assign_driver() -> Msg {
    Msg::Command(Command::AssignDriver {
        driver: "driver".parse().unwrap(),
        prompt: SENTINEL.into(),
        background: false,
        isolation: Isolation::None,
        parent: None,
        shift: None,
        model: None,
        account: None,
    })
}

pub fn running(a: &mut A) {
    a.step(started(R())).unwrap();
    a.step(text_stream(R(), "hi")).unwrap();
}

pub fn tool_call(needs_permission: bool) -> ToolCall {
    ToolCall {
        id: call(),
        name: "bash".into(),
        input: serde_json::json!({"command": SENTINEL}),
        needs_permission,
    }
}

pub fn with_tool(a: &mut A) {
    running(a);
    a.step(Msg::ToolCallRequested {
        shift: R(),
        call: tool_call(true),
    })
    .unwrap();
}

pub fn permission_request() -> PermissionRequest {
    PermissionRequest {
        id: perm(),
        driver: "driver".parse().unwrap(),
        shift: R(),
        call: call(),
        tool: "bash".into(),
        summary: SENTINEL.into(),
    }
}

pub fn with_perm(a: &mut A) {
    with_tool(a);
    a.step(Msg::PermissionNeeded {
        request: permission_request(),
    })
    .unwrap();
}

pub fn none(_: &mut A) {}

pub struct Case {
    pub name: &'static str,
    pub setup: fn(&mut A),
    pub msg: Msg,
    pub expect: Vec<&'static str>,
}

/// The nine shift inputs, the order list and the log row of a new shift.
pub fn new_shift_keys() -> Vec<&'static str> {
    vec![
        "model:shifts:order",
        "model:log",
        "model:shift:<id>:meta",
        "model:shift:<id>:status",
        "model:shift:<id>:turns",
        "model:shift:<id>:usage",
        "model:shift:<id>:progress",
        "model:shift:<id>:blocks",
        "model:shift:<id>:tail",
        "model:shift:<id>:error",
        "model:shift:<id>:cancel_requested",
    ]
}

pub fn normalise(key: &str) -> String {
    key.split(':')
        .map(|seg| {
            if seg.len() == 26 && seg.chars().all(|c| c.is_ascii_alphanumeric()) {
                "<id>"
            } else {
                seg
            }
        })
        .collect::<Vec<_>>()
        .join(":")
}

pub fn norm_keys(w: &[(NodeKey, Value)]) -> Vec<String> {
    let mut v: Vec<String> = w.iter().map(|(k, _)| normalise(k)).collect();
    v.sort();
    v
}

fn def() -> DriverDef {
    DriverDef {
        name: "reviewer".parse().unwrap(),
        description: SENTINEL.into(),
        role: Role::Driver,
        tools: ToolPolicy::default(),
        model: ModelRef::Inherit,
        account: None,
        permission_mode: PermissionMode::Default,
        max_turns: None,
        max_tokens_total: None,
        max_cost_usd: None,
        effort: None,
        skills: vec![],
        hooks: Default::default(),
        memory: None,
        background: false,
        isolation: Isolation::None,
        omit_project_rules: false,
        color: None,
        checkpoints: vec![],
        navigator: None,
        initial_prompt: None,
        auto_compact_at: None,
        fallback: None,
        done: Default::default(),
        system_prompt: SENTINEL.into(),
        source: DefSource {
            path: None,
            scope: Scope::Builtin,
        },
    }
}

fn setup_hook(a: &mut A) {
    let h = busfactory_core::state::value::map([
        ("id", s("h1")),
        ("event", s("stop")),
        ("shift", Value::Null),
    ]);
    poke(a, "model:hooks:due", Value::List(vec![h].into()));
}

fn setup_navigator(a: &mut A) {
    let q = busfactory_core::state::value::map([("fork", Value::I64(7))]);
    poke(a, "model:navigator:queue", Value::List(vec![q].into()));
}

fn setup_compacting(a: &mut A) {
    running(a);
    a.step(Msg::Command(Command::Compact { shift: R() }))
        .unwrap();
}

fn setup_finished(a: &mut A) {
    running(a);
    a.step(Msg::ShiftFinished {
        shift: R(),
        result: ShiftResult {
            shift_id: R(),
            driver: "driver".parse().unwrap(),
            status: ShiftStatus::Completed,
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

fn setup_queued(a: &mut A) {
    a.step(assign_driver()).unwrap();
}

fn setup_checkpoint(a: &mut A) {
    a.step(Msg::CheckpointHit {
        checkpoint: Checkpoint::BeforePlan,
        detail: SENTINEL.into(),
    })
    .unwrap();
}

fn cmd(c: Command, expect: Vec<&'static str>) -> Case {
    Case {
        name: "Command",
        setup: none,
        msg: Msg::Command(c),
        expect,
    }
}

fn cmd_on(setup: fn(&mut A), c: Command, expect: Vec<&'static str>) -> Case {
    Case {
        name: "Command",
        setup,
        msg: Msg::Command(c),
        expect,
    }
}

/// Every `Msg` variant at least once, with the exact keys its write set must contain besides
/// `eng:msg_seq` and `model:last_msg`, which every message writes.
pub fn cases() -> Vec<Case> {
    let t = SENTINEL.to_string();
    let mut v = vec![
        Case {
            name: "Key",
            setup: none,
            msg: Msg::Key(KeyEvent {
                code: KeyCode::Char('p'),
                ctrl: false,
                alt: false,
                shift: false,
            }),
            expect: vec![],
        },
        Case {
            name: "Mouse",
            setup: none,
            msg: Msg::Mouse(MouseEvent {
                kind: MouseKind::Down,
                col: 1,
                row: 2,
            }),
            expect: vec![],
        },
        Case {
            name: "Ui",
            setup: none,
            msg: Msg::Ui(UiIntent::Focus(Pane::Log)),
            expect: vec!["ctrl:focus"],
        },
        Case {
            name: "Resize",
            setup: none,
            msg: Msg::Resize { cols: 98, rows: 46 },
            expect: vec!["ctrl:size"],
        },
        Case {
            name: "Tick",
            setup: none,
            msg: Msg::Tick,
            expect: vec!["eng:tick", "eng:ticks_dropped"],
        },
        Case {
            name: "SubmitPrompt",
            setup: none,
            msg: Msg::SubmitPrompt { text: t.clone() },
            expect: {
                let mut k = new_shift_keys();
                k.push("eng:shift_seq");
                k
            },
        },
        Case {
            name: "ShiftStarted",
            setup: none,
            msg: started(R()),
            expect: new_shift_keys(),
        },
        Case {
            name: "ShiftStarted",
            setup: setup_queued,
            msg: started(first_delegated()),
            expect: vec![
                "model:log",
                "model:shift:<id>:blocks",
                "model:shift:<id>:meta",
                "model:shift:<id>:status",
                "model:shift:<id>:tail",
            ],
        },
        Case {
            name: "Stream",
            setup: running,
            msg: Msg::Stream {
                shift: R(),
                chunks: vec![
                    StreamChunk::TextDelta(t.clone()),
                    StreamChunk::Usage(Usage {
                        output_tokens: 5,
                        ..Usage::default()
                    }),
                ],
            },
            expect: vec!["model:shift:<id>:tail", "model:shift:<id>:usage"],
        },
        Case {
            name: "Stream",
            setup: |a| a.step(started(R())).unwrap(),
            msg: text_stream(R(), "first"),
            expect: vec!["model:shift:<id>:status", "model:shift:<id>:tail"],
        },
        Case {
            name: "Stream",
            setup: running,
            msg: text_stream(R(), &"x\n".repeat(40 * 1024)),
            expect: vec!["model:shift:<id>:blocks", "model:shift:<id>:tail"],
        },
        Case {
            name: "ToolCallRequested",
            setup: running,
            msg: Msg::ToolCallRequested {
                shift: R(),
                call: tool_call(false),
            },
            expect: vec![
                "model:log",
                "model:shift:<id>:blocks",
                "model:shift:<id>:tail",
                "model:tools:pending",
            ],
        },
        Case {
            name: "ToolCallFinished",
            setup: with_tool,
            msg: Msg::ToolCallFinished {
                shift: R(),
                call_id: call(),
                result: ToolResult {
                    content: t.clone(),
                    is_error: false,
                    ..Default::default()
                },
                duration: Duration::from_millis(3),
            },
            expect: vec![
                "model:log",
                "model:shift:<id>:blocks",
                "model:shift:<id>:tail",
                "model:tools:pending",
            ],
        },
        Case {
            name: "PermissionNeeded",
            setup: with_tool,
            msg: Msg::PermissionNeeded {
                request: permission_request(),
            },
            expect: vec![
                "ctrl:modal",
                "model:permissions:open",
                "model:shift:<id>:status",
                "model:tools:pending",
            ],
        },
        Case {
            name: "PermissionDecided",
            setup: with_perm,
            msg: Msg::PermissionDecided {
                id: perm(),
                decision: Decision::Allow,
                reason: None,
            },
            expect: vec![
                "ctrl:modal",
                "model:permissions:open",
                "model:shift:<id>:status",
                "model:tools:pending",
            ],
        },
        Case {
            name: "ShiftFinished",
            setup: running,
            msg: Msg::ShiftFinished {
                shift: R(),
                result: ShiftResult {
                    shift_id: R(),
                    driver: "driver".parse().unwrap(),
                    status: ShiftStatus::Completed,
                    turns: 4,
                    usage: Usage::default(),
                    summary: t.clone(),
                    summary_file: None,
                    duration: Duration::from_secs(1),
                    error: None,
                    worktree: None,
                    verified: false,
                },
            },
            expect: vec![
                "model:log",
                "model:shift:<id>:blocks",
                "model:shift:<id>:meta",
                "model:shift:<id>:progress",
                "model:shift:<id>:status",
                "model:shift:<id>:tail",
                "model:shift:<id>:turns",
                "model:shift:<id>:usage",
            ],
        },
        Case {
            name: "ShiftFailed",
            setup: running,
            msg: Msg::ShiftFailed {
                shift: R(),
                error: ShiftError {
                    kind: ShiftErrorKind::Provider,
                    message: t.clone(),
                    retryable: true,
                },
            },
            expect: vec![
                "model:log",
                "model:shift:<id>:blocks",
                "model:shift:<id>:error",
                "model:shift:<id>:status",
                "model:shift:<id>:tail",
            ],
        },
        Case {
            name: "UsageUpdate",
            setup: running,
            msg: Msg::UsageUpdate {
                shift: R(),
                usage: Usage {
                    input_tokens: 9,
                    ..Usage::default()
                },
            },
            expect: vec!["model:shift:<id>:usage"],
        },
        Case {
            name: "HookFired",
            setup: setup_hook,
            msg: Msg::HookFired {
                shift: None,
                event: HookEvent::Stop,
                outcome: HookOutcome {
                    exit_code: 0,
                    message: Some(t.clone()),
                },
            },
            expect: vec!["model:hooks:due", "model:log"],
        },
        Case {
            name: "NavigatorAnswered",
            setup: setup_navigator,
            msg: Msg::NavigatorAnswered {
                junction: JunctionId(7),
                question: NavigatorQuestion {
                    kind: "which_file".into(),
                    context: t.clone(),
                    choices: vec![t.clone()],
                },
                answer: NavigatorAnswer {
                    choice: t.clone(),
                    p: 0.9,
                    verdict: Verdict::Sharp,
                    latency: std::time::Duration::ZERO,
                    source: PSource::Logprob,
                },
            },
            expect: vec![
                "model:log",
                "model:navigator:junctions",
                "model:navigator:last:which_file",
                "model:navigator:queue",
            ],
        },
        Case {
            name: "InstructorSpoke",
            setup: setup_checkpoint,
            msg: Msg::InstructorSpoke {
                checkpoint: Checkpoint::BeforePlan,
                advice: t.clone(),
                tokens_read: 1000,
            },
            expect: vec![
                "model:instructor:advice",
                "model:instructor:state",
                "model:log",
            ],
        },
        Case {
            name: "CheckpointHit",
            setup: none,
            msg: Msg::CheckpointHit {
                checkpoint: Checkpoint::SameErrorX2,
                detail: t.clone(),
            },
            expect: vec!["model:instructor:state", "model:log"],
        },
        Case {
            name: "Compacted",
            setup: setup_compacting,
            msg: Msg::Compacted {
                shift: R(),
                pre_tokens: 90_000,
            },
            expect: vec![
                "model:log",
                "model:shift:<id>:blocks",
                "model:shift:<id>:status",
                "model:shift:<id>:tail",
            ],
        },
        Case {
            name: "TransferWritten",
            setup: none,
            msg: Msg::TransferWritten {
                path: t.clone().into(),
            },
            expect: vec!["model:transfer:latest", "model:log"],
        },
        Case {
            name: "DriversReloaded",
            setup: none,
            msg: Msg::DriversReloaded {
                defs: vec![def()],
                warnings: vec![t.clone()],
            },
            expect: vec!["model:drivers:defs", "model:drivers:warnings", "model:log"],
        },
        Case {
            name: "Said",
            setup: none,
            msg: Msg::Said { text: t.clone() },
            expect: vec!["model:log"],
        },
        Case {
            name: "AccountsReloaded",
            setup: none,
            msg: Msg::AccountsReloaded {
                accounts: vec![AccountView {
                    name: AccountName("anthropic-work".into()),
                    provider: "anthropic".into(),
                    label: "work".into(),
                    default_model: None,
                    key_ref: "keyring:busfactory/anthropic-work".into(),
                    models: vec![],
                }],
            },
            expect: vec!["model:accounts", "model:log"],
        },
        Case {
            name: "AccountOpDone",
            setup: none,
            msg: Msg::AccountOpDone {
                op: "add".into(),
                account: "work".into(),
                ok: true,
                text: t.clone(),
            },
            expect: vec!["model:log"],
        },
        Case {
            name: "AccountPrompt",
            setup: none,
            msg: Msg::AccountPrompt {
                account: "work".into(),
                line: t.clone(),
            },
            expect: vec![],
        },
        Case {
            name: "IoError",
            setup: none,
            msg: Msg::IoError {
                context: t.clone(),
                error: t.clone(),
            },
            expect: vec!["model:log"],
        },
        Case {
            name: "Shutdown",
            setup: none,
            msg: Msg::Shutdown {
                reason: ShutdownReason::Signal,
            },
            expect: vec!["eng:shutdown"],
        },
        Case {
            name: "ModelSwitched",
            setup: running,
            msg: Msg::ModelSwitched {
                id: 1,
                target: ModelTarget::Run(R()),
                to: Ok(Some((ModelId("m2".into()), AccountName("acct".into())))),
            },
            expect: vec!["model:log", "model:shift:<id>:meta", "model:session:assist"],
        },
        Case {
            name: "ShiftSwitched",
            setup: running,
            msg: Msg::ShiftSwitched {
                shift: R(),
                from: AccountName("acct".into()),
                to: AccountName("backup".into()),
                model: ModelId("m2".into()),
            },
            expect: vec!["model:log", "model:shift:<id>:meta"],
        },
        Case {
            name: "RoutesLoaded",
            setup: none,
            msg: Msg::RoutesLoaded {
                rows: vec![busfactory_core::route::RouteRow {
                    name: "review".into(),
                    scope: "project".into(),
                    description: t.clone(),
                    drivers: vec!["explore".into()],
                    error: None,
                    runner: Some("chain".into()),
                    bundle: None,
                    all_attached: false,
                    without_lead: false,
                }],
                shown: Some(RouteShown {
                    name: "review".into(),
                    text: t.clone(),
                    summary: t.clone(),
                }),
                said: Some(t.clone()),
            },
            expect: vec!["model:log", "model:route:shown", "model:routes"],
        },
        Case {
            name: "Persisted",
            setup: none,
            msg: Msg::Persisted,
            expect: vec!["eng:snapshot_ms", "eng:snapshot_seq"],
        },
    ];
    let _ = &t;
    // Every `Command` variant.
    v.extend([
        cmd(
            Command::AssignDriver {
                driver: "driver".parse().unwrap(),
                prompt: SENTINEL.into(),
                background: true,
                isolation: Isolation::Worktree,
                parent: None,
                shift: None,
                model: None,
                account: None,
            },
            {
                let mut k = new_shift_keys();
                k.push("eng:shift_seq");
                k
            },
        ),
        cmd_on(
            running,
            Command::Fork {
                prompt: SENTINEL.into(),
                parent: None,
                shift: None,
            },
            {
                let mut k = new_shift_keys();
                k.push("eng:shift_seq");
                k
            },
        ),
        cmd_on(
            running,
            Command::Cancel { shift: R() },
            vec!["model:shift:<id>:cancel_requested"],
        ),
        cmd_on(
            setup_queued,
            Command::Cancel {
                shift: first_delegated(),
            },
            vec![
                "model:shift:<id>:cancel_requested",
                "model:shift:<id>:status",
            ],
        ),
        cmd_on(
            setup_finished,
            Command::Resume {
                shift: R(),
                message: SENTINEL.into(),
                parent: None,
            },
            vec![
                "model:shift:<id>:cancel_requested",
                "model:shift:<id>:error",
                "model:shift:<id>:meta",
                "model:shift:<id>:status",
            ],
        ),
        cmd_on(
            running,
            Command::SendMessage {
                shift: R(),
                text: SENTINEL.into(),
            },
            vec![
                "model:log",
                "model:shift:<id>:blocks",
                "model:shift:<id>:tail",
            ],
        ),
        cmd_on(
            with_perm,
            Command::Permission {
                id: perm(),
                decision: Decision::Deny,
            },
            vec![
                "ctrl:modal",
                "model:permissions:open",
                "model:shift:<id>:status",
                "model:tools:pending",
            ],
        ),
        cmd_on(
            running,
            Command::Retry { shift: R() },
            vec![
                "model:shift:<id>:cancel_requested",
                "model:shift:<id>:error",
                "model:shift:<id>:status",
            ],
        ),
        cmd_on(
            setup_queued,
            Command::Background {
                shift: first_delegated(),
            },
            vec!["model:log", "model:shift:<id>:meta"],
        ),
        cmd(Command::Focus(Pane::Cards), vec!["ctrl:focus"]),
        cmd(Command::Scroll(Pane::Log, 3), vec!["ctrl:scroll:log"]),
        cmd(
            Command::Select(Pane::Cards, Selection::Next),
            vec!["ctrl:selected:card"],
        ),
        cmd(
            Command::Select(Pane::Log, Selection::Index(4)),
            vec!["ctrl:selected:log"],
        ),
        cmd(Command::Select(Pane::Instructor, Selection::Next), vec![]),
        cmd(
            Command::OpenTranscript(R()),
            vec!["ctrl:modal", "ctrl:transcript"],
        ),
        cmd(
            Command::PaletteText(SENTINEL.into()),
            vec!["ctrl:palette:text", "ctrl:screen:sel"],
        ),
        cmd(
            Command::OpenScreen(Screen::Drivers),
            vec!["ctrl:modal", "ctrl:palette:text", "ctrl:screen:sel"],
        ),
        cmd(Command::CloseModal, vec!["ctrl:modal"]),
        cmd(
            Command::OpenPalette,
            vec!["ctrl:modal", "ctrl:palette:text", "ctrl:screen:sel"],
        ),
        cmd(Command::OpenHelp, vec!["ctrl:modal"]),
        cmd(
            Command::Route {
                name: SENTINEL.into(),
                input: SENTINEL.into(),
            },
            vec!["model:log"],
        ),
        cmd(
            Command::LogbookUpdate {
                section: "goal".into(),
                text: SENTINEL.into(),
            },
            vec!["model:logbook"],
        ),
        cmd(
            Command::CreateTransfer {
                outcome: Some(Outcome::PartialPlus),
            },
            vec!["model:log"],
        ),
        cmd_on(
            running,
            Command::Compact { shift: R() },
            vec!["model:shift:<id>:status"],
        ),
        cmd(
            Command::SetModel {
                target: ModelTarget::Lead,
                model: "haiku".into(),
            },
            vec!["model:session:assist"],
        ),
        cmd(
            Command::RouteFile(RouteFile::Save {
                name: SENTINEL.into(),
                user: false,
                force: false,
            }),
            vec![],
        ),
        cmd(
            Command::RouteAuthor {
                goal: SENTINEL.into(),
                write: true,
                edit: None,
            },
            vec![],
        ),
        cmd(Command::Clear, vec!["model:log"]),
        cmd(Command::Quit { force: true }, vec!["eng:shutdown"]),
    ]);
    v
}
