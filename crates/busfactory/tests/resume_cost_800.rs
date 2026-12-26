#![cfg(unix)]

mod common;
#[path = "common/stand_in.rs"]
mod stand_in_claude;
#[allow(dead_code)]
#[path = "common/terminal.rs"]
mod terminal;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busfactory_core::config::Hooks;
use busfactory_core::route::durable::{peek, resume_command, Peek};
use busfactory_core::route::host::{RoutePort, RouteSchedule, VendorStop};
use busfactory_core::route::sched::{JourneyState, Status};
use busfactory_core::route::{HostError, StopOutcome};
use busfactory_core::tools::RunRoute;
use busfactory_core::{DriverDef, DriverName, HookRunner, Limits, Orchestrator, Redactor, ShiftId};
use busfactory_testkit::{xdg_temp, Xdg};
use common::mcp_client::{McpClient, Protocol};
use common::{command, stderr};
use indexmap::IndexMap;
use serde_json::{json, Value};
use stand_in_claude::{install, log, only_path};
use terminal::{Terminal, PATIENCE};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PAID: f64 = 0.42;
const LIMIT: f64 = 2.0;
const STOPS: [&str; 7] = ["a", "b", "c", "d", "e", "f", "g"];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Door {
    Mcp,
    Resume,
    ResumeHeadless,
    Yes,
    Attached,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Live,
    Headless,
    Mixed,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Earlier {
    Nothing,
    Some,
    Over,
    Unknown,
}

#[test]
#[ignore = "this is the stand-in for the claude program, the tests start it"]
fn stand_in() {
    if std::env::var_os("STAND_IN_ARGS").is_some() {
        stand_in_claude::run();
        std::process::exit(0);
    }
}

fn wait_for<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let began = Instant::now();
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(began.elapsed() < PATIENCE, "never: {what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn is_live(kind: Kind, at: usize) -> bool {
    match kind {
        Kind::Live => true,
        Kind::Headless => false,
        Kind::Mixed => at % 2 == 0,
    }
}

fn claude_of_both_kinds(home: &Path) {
    install(home);
    let bin = home.join("bin");
    let live = std::fs::read_to_string(bin.join("claude")).unwrap();
    std::fs::write(bin.join("interactive"), live).unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let recorded = repo.join("fixtures/claude-code/spike-281/02-help.txt");
    std::fs::copy(recorded, home.join("help.txt")).unwrap();
    let package = repo.join("examples/extensions/reference-cli");
    let stream = std::fs::read_to_string(package.join("fixtures/basic.jsonl")).unwrap();
    let stream = stream.lines().map(|line| {
        let mut line: Value = serde_json::from_str(line).unwrap();
        if line["type"] == "result" {
            line["total_cost_usd"] = json!(PAID);
        }
        format!("{line}\n")
    });
    std::fs::write(home.join("stream.jsonl"), stream.collect::<String>()).unwrap();
    let script = r##"#!/bin/sh
H='HOME_DIR'
hold() {
  n=$(grep -c '"did":"paid"' "$H/stand-in.jsonl" 2>/dev/null)
  f="$H/hold-$1-${n:-0}"
  if [ -e "$f" ]; then
    : > "$H/held"
    while [ -e "$f" ]; do sleep 0.05; done
    exit 1
  fi
}
headless=
for a in "$@"; do [ "$a" = -p ] && headless=yes; done
case "$1" in
  --version) hold probe; echo "2.1.311 (Claude Code)"; exit 0;;
  --help) cat "$H/help.txt"; sh "$H/bin/interactive" --help; exit 0;;
esac
if [ -z "$headless" ]; then hold start; exec sh "$H/bin/interactive" "$@"; fi
cat > /dev/null
echo '{"did":"start"}' >> "$H/stand-in.jsonl"
hold asked
echo '{"did":"paid"}' >> "$H/stand-in.jsonl"
cat "$H/stream.jsonl"
"##;
    let script = script.replace("HOME_DIR", &home.display().to_string());
    std::fs::write(bin.join("claude"), script).unwrap();
    let registry = home.join("registry").display().to_string();
    let package = package.display().to_string();
    for args in [
        ["publish", &package],
        ["install", "org.devshell.busfactory.reference-cli"],
    ] {
        let mut install = command(home);
        install
            .args(["extensions", "--registry", &registry])
            .args(args);
        let out = install.output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", stderr(&out));
    }
}

struct Cell {
    home: Xdg,
    door: Door,
    kind: Kind,
    earlier: Earlier,
    twice: bool,
}

impl Cell {
    fn path(&self, name: &str) -> PathBuf {
        self.home.path().join(name)
    }

    fn program(&self, args: &[&str]) -> Command {
        let mut c = command(self.home.path());
        c.args(args).env("PATH", only_path(self.home.path()));
        c
    }

    fn did(&self, what: &str) -> usize {
        let all = log(self.home.path()).into_iter();
        all.filter(|l| l["did"] == what).count()
    }

    fn runs(&self) -> PathBuf {
        self.path(".local/state/busfactory/route-runs")
    }

    fn journey(&self) -> Option<Uuid> {
        let mut all = std::fs::read_dir(self.runs()).ok()?.flatten();
        Uuid::parse_str(all.next()?.file_name().to_str()?).ok()
    }

    fn seen(&self) -> Option<Peek> {
        peek(&self.runs(), self.journey()?).ok()
    }

    fn known_at_the_kill(&self, last: bool) -> Earlier {
        match self.earlier {
            Earlier::Nothing => Earlier::Nothing,
            Earlier::Unknown if last => Earlier::Unknown,
            _ => Earlier::Some,
        }
    }

    fn prepare(&self) {
        let project = self.path("proj/.busfactory/routes");
        std::fs::create_dir_all(&project).unwrap();
        let mut text = "[live]\npermission_mode = \"default\"\n\n".to_owned();
        if self.kind == Kind::Headless {
            text = "description = \"d\"\n\n".to_owned();
        }
        for (at, id) in STOPS.iter().enumerate() {
            let last = (at == 2) == self.twice;
            let prompt = match (at, self.known_at_the_kill(last)) {
                (1 | 2, Earlier::Unknown) => format!("wait: free-{id}\n"),
                (1 | 2, _) => format!("pay\nwait: free-{id}\n"),
                _ => format!("work on {id}"),
            };
            let live = is_live(self.kind, at);
            text += &format!(
                "[[stop]]\nid = \"{id}\"\ndriver = \"explore\"\nruntime = \"cli.claude\"\nlive = {live}\nprompt = '''{prompt}'''\n\n"
            );
        }
        for to in &STOPS[1..] {
            text += &format!("[[connection]]\nfrom = \"a\"\nto = \"{to}\"\n\n");
        }
        std::fs::write(project.join("alpha.toml"), text).unwrap();
        if self.kind != Kind::Headless {
            let approve = self.program(&["route", "approve", "alpha"]);
            let mut t = Terminal::open(approve, 200, 60);
            t.shows("Type yes to approve");
            t.keys("yes\r");
            assert!(t.ended(), "{}", t.text());
        }
    }

    fn killed(&self, mut going: Command, at: usize, last: bool, headless: bool) {
        let live = is_live(self.kind, at) && !headless;
        let known = self.known_at_the_kill(last);
        let paid = self.did("paid") + usize::from(known != Earlier::Nothing);
        let hold = match (known, live) {
            (Earlier::Nothing, true) => Some("start"),
            (Earlier::Nothing | Earlier::Some, false) => Some("probe"),
            (_, false) => Some("asked"),
            (_, true) => None,
        };
        let hold = hold.map(|at| self.path(&format!("hold-{at}-{paid}")));
        if let Some(hold) = &hold {
            std::fs::write(hold, "").unwrap();
        }
        let waited = self.did("waiting");
        let said = std::fs::File::create(self.path("going")).unwrap();
        let mut child = going
            .stdin(Stdio::null())
            .stdout(said.try_clone().unwrap())
            .stderr(said)
            .spawn()
            .unwrap();
        wait_for("it works", || {
            let over = child.try_wait().unwrap();
            let said = || std::fs::read_to_string(self.path("going")).unwrap();
            assert!(
                over.is_none(),
                "{self}: it ended early: {}\n{}",
                said(),
                self.told()
            );
            let held = match hold {
                Some(_) => self.path("held").exists(),
                None => self.did("waiting") > waited,
            };
            held.then_some(())
        });
        child.kill().unwrap();
        child.wait().unwrap();
        if let Some(hold) = hold {
            std::fs::remove_file(hold).unwrap();
            std::fs::remove_file(self.path("held")).unwrap();
        }
        wait_for("nobody owns it", || (!self.seen()?.live).then_some(()));
        std::thread::sleep(Duration::from_millis(200));
        let freed = if last { &STOPS[..] } else { &STOPS[at..=at] };
        for stop in freed {
            std::fs::write(self.path(&format!("free-{stop}")), "").unwrap();
        }
    }

    fn told(&self) -> String {
        let Some(id) = self.journey() else {
            return "no journey".to_owned();
        };
        let mut all = Vec::new();
        for entry in std::fs::read_dir(self.runs().join(id.to_string())).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let journal = name.ends_with(".jsonl") && !name.starts_with("clis-");
            if journal || name == "shift_costs" {
                let text = std::fs::read_to_string(&path).unwrap();
                let lines: Vec<&str> = text.lines().collect();
                let from = lines.len().saturating_sub(6);
                all.push(format!("{name}:\n{}", lines[from..].join("\n")));
            }
        }
        all.join("\n")
    }

    fn by_hand(&self, headless: bool) -> Command {
        let id = self.journey().unwrap();
        let mut args = vec!["route".to_owned(), "resume".to_owned(), id.to_string()];
        if headless {
            args.push("--headless".to_owned());
        }
        let command = resume_command(&self.runs(), id);
        let mut next = self.seen().unwrap().route_scheduler;
        next.interrupt();
        next.resume();
        for (key, status) in next.stops() {
            if command.contains(&format!("--approve {key}")) {
                args.extend(["--approve".to_owned(), key.to_owned()]);
            } else if *status == Status::RequiresReconciliation {
                args.extend(["--not-applied".to_owned(), key.to_owned()]);
            }
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.program(&args)
    }

    fn through_the_door(&self) -> String {
        let id = self.journey().unwrap();
        match self.door {
            Door::Resume | Door::ResumeHeadless => {
                let mut going = self.by_hand(self.door == Door::ResumeHeadless);
                let said = std::fs::File::create(self.path("resumed")).unwrap();
                let mut going = going
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(said)
                    .spawn()
                    .unwrap();
                let began = Instant::now();
                while going.try_wait().unwrap().is_none() {
                    if began.elapsed() > PATIENCE {
                        going.kill().unwrap();
                        let said = std::fs::read_to_string(self.path("resumed")).unwrap();
                        panic!("{self}: the resume never ends: {said}");
                    }
                    std::thread::sleep(Duration::from_millis(30));
                }
                std::fs::read_to_string(self.path("resumed")).unwrap()
            }
            Door::Mcp => {
                let server = self.program(&["mcp", "--allow", "run", "--max-cost-usd", "2"]);
                let mut client = McpClient::spawn(server, Protocol::V2025_11_25, self.home.path());
                client.initialize_legacy().unwrap();
                let about = json!({ "journey_id": id });
                let started = client.call("journey_resume", about).unwrap();
                let run = json!({ "execution": started["structuredContent"]["execution"] });
                let ended = wait_for("the run is over", || {
                    let status = client.call("execution_status", run.clone()).unwrap();
                    (!status["structuredContent"]["exit_code"].is_null()).then_some(status)
                });
                ended.to_string()
            }
            Door::Yes => {
                let mut t = Terminal::open(self.program(&[]), 160, 60);
                t.until("the first paint", |s| s.lines().count() > 20);
                if self.kind == Kind::Headless {
                    std::thread::sleep(Duration::from_millis(1500));
                    assert!(!t.text().contains("alpha"), "{self}: {}", t.text());
                    return "no tab".to_owned();
                }
                t.shows("alpha (ro) !");
                t.keys("\u{1b}2");
                t.until("what y does", |s| {
                    s.contains("y goes on") || s.contains("y says why")
                });
                t.keys("y");
                let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
                let asked = t.until("an answer", |s| {
                    s.contains("[ Not now ]") || words(s).contains("It can't go on.")
                });
                if !asked.contains("[ Not now ]") {
                    return words(&asked);
                }
                t.keys("\u{1b}[C\r");
                let mut last = (Instant::now(), String::new());
                wait_for("it rests", || {
                    let now = (self.did("paid"), self.did("start"));
                    let state = self.seen()?.route_scheduler.state();
                    let now = format!("{now:?} {state:?}");
                    if now != last.1 {
                        last = (Instant::now(), now);
                    }
                    (last.0.elapsed() > Duration::from_secs(4)).then_some(())
                });
                words(&asked) + &words(&t.text())
            }
            Door::Attached => self.attached(id),
        }
    }

    fn attached(&self, id: Uuid) -> String {
        struct Port;
        #[async_trait::async_trait]
        impl RoutePort for Port {
            fn drivers(&self) -> IndexMap<DriverName, DriverDef> {
                IndexMap::new()
            }
            fn account(&self, _: &DriverName, _: ShiftId) -> (String, String) {
                (String::new(), String::new())
            }
            async fn vendor(
                &self,
                _: VendorStop,
                _: &CancellationToken,
            ) -> Result<StopOutcome, HostError> {
                Err(HostError::Failed("not here".into()))
            }
        }
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _inside = runtime.enter();
        let project = self.path("proj");
        let (tx, _rx) = tokio::sync::mpsc::channel(64);
        let hooks = HookRunner::new(
            &Hooks::default(),
            vec![],
            project.clone(),
            "s".into(),
            None,
            None,
        );
        let tool = Arc::new(RunRoute::new(
            Orchestrator::new(Limits::default(), tx),
            Arc::new(hooks),
            busfactory_core::route::dirs(&project, None),
            None,
            Some(RouteSchedule {
                root: self.runs(),
                grants: Mutex::new(None),
                by: "me".into(),
                redactor: Redactor::new(),
                port: Arc::new(Port),
            }),
            None,
        ));
        let fingerprint = tool
            .attached_plan("attached_journey_resume", &id.to_string(), "")
            .ok()
            .map(|planned| planned.1);
        match tool.resume_without_lead(id, &[], &CancellationToken::new(), fingerprint.as_deref()) {
            Ok(_) => "it went on".to_owned(),
            Err(why) => why,
        }
    }

    fn check(&self) -> Result<(), String> {
        claude_of_both_kinds(self.home.path());
        self.prepare();
        let mut first = self.program(&["route", "run", "alpha", "x"]);
        first.env("BUSFACTORY_MAX_COST_USD", LIMIT.to_string());
        let at = |stop| {
            if self.earlier == Earlier::Nothing {
                0
            } else {
                stop
            }
        };
        self.killed(first, at(1), !self.twice, false);
        if self.twice {
            let headless = [Door::Mcp, Door::ResumeHeadless].contains(&self.door)
                && self.kind != Kind::Headless;
            self.killed(self.by_hand(headless), at(2), true, headless);
        }
        let mut limit = LIMIT;
        if self.earlier == Earlier::Over {
            limit = 0.4;
            let dir = self.runs().join(self.journey().unwrap().to_string());
            std::fs::write(dir.join("max_cost_usd"), "0.4\n").unwrap();
        }
        let spent = || self.did("paid") as f64 * PAID;
        let (before, starts) = (spent(), self.did("start"));
        let said = self.through_the_door();
        let (all, new) = (spent(), self.did("start") - starts);
        let state = self.seen().unwrap().route_scheduler.state();
        println!("{self}: {before:.2} then {all:.2}, {new} started, {state:?}");
        let must = |holds: bool, what: &str| {
            match holds {
            true => Ok(()),
            false => Err(format!(
                "{self}: {what}: {before:.2} before, {all:.2} after, {new} started, {state:?}\n{said}\n{}",
                self.told()
            )),
        }
        };
        must(
            all < limit.max(before) + PAID + 0.001 || all == before,
            "it went past its limit",
        )?;
        let refuses_all =
            self.door == Door::Attached || (self.door == Door::Yes && self.kind == Kind::Headless);
        let why = match self.earlier {
            _ if refuses_all => {
                must(
                    new == 0 && !said.contains("it went on"),
                    "it is not refused",
                )?;
                return must(
                    self.door == Door::Yes || said.contains("busfactory route resume"),
                    "it names no command",
                );
            }
            Earlier::Nothing if self.door == Door::Mcp => {
                must(
                    new == 0 && all == before,
                    "a client went on with a held stop",
                )?;
                return must(said.contains("--approve a"), "it names no command");
            }
            _ if self.door == Door::Yes && self.kind == Kind::Mixed => {
                must(new == 0 && all == before, "it went on")?;
                let why = ["needs a lead", "is not known"];
                return must(
                    why.iter().any(|why| said.contains(why)),
                    "it does not say why",
                );
            }
            Earlier::Nothing | Earlier::Some => {
                must(new > 0 && all > before, "it did not go on")?;
                return must(
                    all > limit || state != JourneyState::Completed,
                    "it ended under its limit",
                );
            }
            Earlier::Over if self.door == Door::Yes => "reaches ~$0.40",
            Earlier::Over => "the limit is $0.40",
            Earlier::Unknown => "what it spent so far is not known",
        };
        must(new == 0 && all == before, "it went on")?;
        must(said.contains(why), "it does not say why")
    }
}

impl std::fmt::Display for Cell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let times = if self.twice { "twice" } else { "once" };
        write!(
            f,
            "{:?} x {:?} x {:?} x {times}",
            self.door, self.kind, self.earlier
        )
    }
}

fn holds_through(door: Door) {
    let mut wrong = Vec::new();
    for kind in [Kind::Live, Kind::Headless, Kind::Mixed] {
        for earlier in [
            Earlier::Nothing,
            Earlier::Some,
            Earlier::Over,
            Earlier::Unknown,
        ] {
            for twice in [false, true] {
                let home = xdg_temp();
                let cell = Cell {
                    home,
                    door,
                    kind,
                    earlier,
                    twice,
                };
                let checked = catch_unwind(AssertUnwindSafe(|| cell.check()));
                match checked {
                    Ok(checked) => wrong.extend(checked.err()),
                    Err(why) => {
                        let why = why.downcast_ref::<String>().cloned();
                        wrong.push(format!("{cell}: {}", why.unwrap_or_default()));
                    }
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n\n")
    );
}

#[test]
fn issue_800_the_limit_holds_over_a_journey_resume_of_a_client() {
    holds_through(Door::Mcp);
}

#[test]
fn issue_800_the_limit_holds_over_a_route_resume() {
    holds_through(Door::Resume);
}

#[test]
fn issue_800_the_limit_holds_over_a_headless_route_resume() {
    holds_through(Door::ResumeHeadless);
}

#[test]
fn issue_800_the_limit_holds_over_y_in_the_tab() {
    holds_through(Door::Yes);
}

#[test]
fn issue_800_the_limit_holds_over_an_attached_client() {
    holds_through(Door::Attached);
}

#[test]
fn issue_800_every_door_to_a_resume_is_in_the_table() {
    fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(&path, found);
            } else if path.extension().is_some_and(|e| e == "rs") {
                found.push(path);
            }
        }
    }
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&crates).unwrap().flatten() {
        let src = entry.path().join("src");
        if src.is_dir() {
            sources(&src, &mut files);
        }
    }
    let marks = [
        "Grants {",
        "resume_saved(",
        "resume_without_lead(",
        ".carry_on(",
        "carry_on: Some(",
        "\"route\".to_owned(), \"resume\"",
        "\"route\", \"resume\"",
    ];
    let mut doors = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let name = file.strip_prefix(&crates).unwrap().display().to_string();
        for line in text.lines().map(str::trim) {
            if !line.starts_with("//") && marks.iter().any(|mark| line.contains(mark)) {
                doors.push(format!("{name}: {line}"));
            }
        }
    }
    doors.sort();
    assert_eq!(
        doors,
        [
            r#"busfactory-core/src/route/host.rs: pub fn take(&self, route: &str, resume: bool) -> Grants {"#,
            r#"busfactory-core/src/route/host.rs: pub struct Grants {"#,
            r#"busfactory-core/src/tools/route.rs: fn resume_saved("#,
            r#"busfactory-core/src/tools/route.rs: let own = host::Grants {"#,
            r#"busfactory-core/src/tools/route.rs: pub fn resume_without_lead("#,
            r#"busfactory-core/src/tools/route.rs: self.resume_saved(journal, &[], session, true, None)"#,
            r#"busfactory-core/src/tools/route.rs: self.resume_saved(journal, reconcile, session, false, staged)"#,
            r#"busfactory-mcp/src/run.rs: "journey_resume" => vec!["route".to_owned(), "resume".into(), text("journey_id")?],"#,
            r#"busfactory-tui/src/app.rs: tool.carry_on(*journey, stop).map(|_| ())"#,
            r#"busfactory-tui/src/remote.rs: match tool.resume_without_lead(journal, reconcile, stop, expect.as_deref()) {"#,
            r#"busfactory/src/cli.rs: ["--cwd", "/some/dir", "route", "resume", "id"].as_slice(),"#,
            r#"busfactory/src/main.rs: carry_on: Some(journey_id),"#,
            r#"busfactory/src/startup.rs: grants: std::sync::Mutex::new(ctx.run.route.clone().map(|route| Grants {"#,
        ],
        "a new way to resume a journey belongs into the table above"
    );
}
