#![cfg(unix)]

mod common;
#[path = "common/stand_in.rs"]
mod stand_in_claude;
#[allow(dead_code)]
#[path = "common/terminal.rs"]
mod terminal;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use busfactory_core::persist::paths::Paths;
use busfactory_testkit::{xdg_temp, Xdg};
use common::{command, stderr};
use serde_json::Value;
use stand_in_claude::{install, log};
use terminal::Terminal;
use uuid::Uuid;

const HEADER_SECRET: &str = "planted-header-secret-31337";
const PROMPT_SECRET: &str = "planted-prompt-secret-4242";
const INPUT_SECRET: &str = "planted-input-secret-9001";

const TWO_STOPS: &str = r#"
[live]
permission_mode = "accept_edits"
mcp = ["depot_read"]

[[stop]]
id = "look"
driver = "general"
runtime = "cli.claude"
live = true
prompt = "look at {{input}} planted-prompt-secret-4242"

[[stop]]
id = "fix"
driver = "general"
runtime = "cli.claude"
live = true
prompt = "fix after ({{prev.summary}})"
"#;

#[test]
#[ignore = "this is the stand-in for the claude program, the tests start it"]
fn stand_in() {
    if std::env::var_os("STAND_IN_ARGS").is_some() {
        stand_in_claude::run();
        std::process::exit(0);
    }
}

fn home() -> Xdg {
    let home = xdg_temp();
    install(home.path());
    std::fs::create_dir_all(home.path().join("proj")).unwrap();
    home
}

fn program(home: &Xdg, args: &[&str]) -> Command {
    let mut c = command(home.path());
    let bin = home.path().join("bin");
    c.args(args).env("PATH", bin);
    c
}

fn ready(home: &Xdg) {
    let dir = home.path().join("proj/.busfactory/routes");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("two.toml"), TWO_STOPS).unwrap();
    let mut t = Terminal::open(program(home, &["route", "approve", "two"]), 200, 60);
    t.shows("Type yes to approve");
    t.keys("yes\r");
    assert!(t.ended(), "{}", t.text());
}

fn run_two(home: &Xdg, env: &[(&str, &str)]) -> (Output, Duration) {
    let mut c = program(home, &["--json", "route", "run", "two", INPUT_SECRET]);
    for (k, v) in env {
        c.env(k, v);
    }
    let began = Instant::now();
    let out = c.output().unwrap();
    (out, began.elapsed())
}

fn journey_dir(home: &Xdg) -> (Uuid, PathBuf) {
    let home = home.path().display().to_string();
    let paths = Paths::resolve(|k| (k == "HOME").then(|| home.clone())).unwrap();
    let runs = paths.state.join("route-runs");
    let mut found: Vec<(Uuid, PathBuf)> = std::fs::read_dir(runs)
        .unwrap()
        .flatten()
        .filter_map(|e| Some((Uuid::parse_str(e.file_name().to_str()?).ok()?, e.path())))
        .collect();
    assert_eq!(found.len(), 1);
    found.remove(0)
}

fn log_text(home: &Xdg) -> String {
    std::fs::read_to_string(
        home.path()
            .join(".local/state/busfactory/logs/busfactory.log"),
    )
    .unwrap_or_default()
}

fn lines_with(text: &str, what: &str) -> usize {
    text.lines().filter(|l| l.contains(what)).count()
}

fn read_request(s: &mut TcpStream) -> String {
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut got = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = s.read(&mut buf).unwrap_or(0);
        if n == 0 {
            break;
        }
        got.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&got).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let want = head
                .lines()
                .find_map(|l| {
                    l.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            if body.len() >= want {
                break;
            }
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

fn receiver() -> (u16, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let keep = seen.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { return };
            let request = read_request(&mut s);
            keep.lock().unwrap().push(request);
            let _ =
                s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}");
        }
    });
    (port, seen)
}

fn hung_receiver() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for s in l.incoming().flatten() {
            held.push(s);
        }
    });
    port
}

fn closed_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn spans_of(request: &str) -> Vec<Value> {
    let body = request.split_once("\r\n\r\n").unwrap().1;
    let body: Value = serde_json::from_str(body).unwrap();
    body["resourceSpans"][0]["scopeSpans"][0]["spans"]
        .as_array()
        .unwrap()
        .clone()
}

fn attr<'a>(span: &'a Value, key: &str) -> Option<&'a Value> {
    span["attributes"]
        .as_array()?
        .iter()
        .find(|a| a["key"] == key)
        .map(|a| &a["value"])
}

fn nothing_secret_anywhere(texts: &[&str]) {
    for text in texts {
        for secret in [HEADER_SECRET, PROMPT_SECRET, INPUT_SECRET] {
            assert!(!text.contains(secret), "{secret} leaked into {text}");
        }
    }
}

#[test]
fn issue_800_a_journey_of_two_live_clis_reaches_a_receiver_as_one_trace() {
    let home = home();
    ready(&home);
    let (port, seen) = receiver();
    let endpoint = format!("http://127.0.0.1:{port}");
    let headers = format!("authorization=Bearer%20{HEADER_SECRET}");
    let (out, _) = run_two(
        &home,
        &[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", &endpoint),
            ("OTEL_EXPORTER_OTLP_HEADERS", &headers),
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));

    let (id, _) = journey_dir(&home);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "one journey, one body: {seen:?}");
    let request = &seen[0];
    assert!(request.starts_with("POST /v1/traces "), "{request}");
    assert!(request
        .to_ascii_lowercase()
        .contains(&format!("authorization: bearer {HEADER_SECRET}")));

    let spans = spans_of(request);
    assert_eq!(spans.len(), 3, "the run and one span for each CLI");
    let trace = format!("{:032x}", id.as_u128());
    assert!(spans.iter().all(|s| s["traceId"] == trace.as_str()));
    assert_eq!(
        spans
            .iter()
            .filter(|s| s.get("parentSpanId").is_none())
            .count(),
        1
    );
    let clis: Vec<&Value> = spans
        .iter()
        .filter(|s| s["name"] == "busfactory.cli")
        .collect();
    let mut stops: Vec<&str> = clis
        .iter()
        .map(|s| {
            attr(s, "busfactory.stop").unwrap()["stringValue"]
                .as_str()
                .unwrap()
        })
        .collect();
    stops.sort_unstable();
    assert_eq!(stops, ["fix", "look"]);
    for cli in &clis {
        assert_eq!(
            attr(cli, "busfactory.cli.state").unwrap()["stringValue"],
            "ended"
        );
        assert_eq!(
            attr(cli, "busfactory.usage.input_tokens").unwrap()["intValue"],
            "1200"
        );
        assert_eq!(
            attr(cli, "busfactory.usage.output_tokens").unwrap()["intValue"],
            "340"
        );
        assert_eq!(
            attr(cli, "busfactory.usage.cost_usd").unwrap()["doubleValue"],
            0.42
        );
        assert!(attr(cli, "busfactory.complete").is_none(), "{cli}");
    }

    let home_dir = home.path().display().to_string();
    let log = log_text(&home);
    assert!(
        !request.contains(&home_dir),
        "no path of the project or the home folder goes out"
    );
    assert!(!request.contains("/proj"), "{request}");
    nothing_secret_anywhere(&[
        &spans.iter().map(Value::to_string).collect::<String>(),
        &log,
        &stderr(&out),
    ]);

    let starts: Vec<Value> = log_start(&home);
    assert_eq!(starts.len(), 2);
    for start in starts {
        let names = start["env"].to_string();
        assert!(
            !names.contains("OTEL_"),
            "the CLIs do not get the exporter's settings: {names}"
        );
    }
}

fn log_start(home: &Xdg) -> Vec<Value> {
    log(home.path())
        .into_iter()
        .filter(|l| l["did"] == "start")
        .collect()
}

#[test]
fn issue_800_nothing_is_sent_unless_the_person_sets_the_variables_and_a_project_cannot() {
    let home = home();
    ready(&home);
    let (port, seen) = receiver();
    let project = home.path().join("proj");
    let asks = format!("OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:{port}\nOTEL_EXPORTER_OTLP_HEADERS=authorization=x\n");
    std::fs::write(project.join(".env"), &asks).unwrap();
    std::fs::write(project.join(".envrc"), format!("export {asks}")).unwrap();
    std::fs::write(
        project.join(".busfactory/otel.toml"),
        format!("endpoint = \"http://127.0.0.1:{port}\"\n"),
    )
    .unwrap();
    let (out, _) = run_two(&home, &[]);
    assert!(out.status.success(), "{}", stderr(&out));
    let (out, _) = run_two(&home, &[("OTEL_EXPORTER_OTLP_HEADERS", "authorization=x")]);
    assert!(out.status.success(), "{}", stderr(&out));
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        seen.lock().unwrap().is_empty(),
        "{:?}",
        seen.lock().unwrap()
    );
    assert_eq!(lines_with(&log_text(&home), "OTLP"), 0);
}

#[test]
fn issue_800_an_address_that_is_neither_https_nor_loopback_is_off_with_one_line() {
    let home = home();
    ready(&home);
    let headers = format!("authorization=Bearer%20{HEADER_SECRET}");
    let (out, _) = run_two(
        &home,
        &[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://203.0.113.9:4318"),
            ("OTEL_EXPORTER_OTLP_HEADERS", &headers),
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let log = log_text(&home);
    assert_eq!(lines_with(&log, "OTLP export is off"), 1, "{log}");
    assert!(!log.contains("203.0.113.9"), "{log}");
    nothing_secret_anywhere(&[&log, &stderr(&out)]);
}

#[test]
fn issue_800_a_dead_receiver_costs_one_log_line_and_the_run_finishes_the_same() {
    let home = home();
    ready(&home);
    let endpoint = format!("http://127.0.0.1:{}", closed_port());
    let headers = format!("authorization=Bearer%20{HEADER_SECRET}");
    let (out, _) = run_two(
        &home,
        &[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", &endpoint),
            ("OTEL_EXPORTER_OTLP_HEADERS", &headers),
        ],
    );
    assert!(out.status.success(), "{}", stderr(&out));
    let (_, dir) = journey_dir(&home);
    let kept = std::fs::read_to_string(dir.join("live.json")).unwrap();
    let kept: Value = serde_json::from_str(&kept).unwrap();
    assert_eq!(kept["state"], "completed", "{kept}");
    let log = log_text(&home);
    assert_eq!(lines_with(&log, "OTLP export failed"), 1, "{log}");
    assert!(!log.contains("127.0.0.1"), "{log}");
    nothing_secret_anywhere(&[&log, &stderr(&out)]);
}

#[test]
fn issue_800_a_receiver_that_never_answers_holds_the_end_of_the_run_for_a_few_seconds_at_most() {
    let plain = home();
    ready(&plain);
    let (_, baseline) = run_two(&plain, &[]);
    let again = home();
    ready(&again);
    let endpoint = format!("http://127.0.0.1:{}", hung_receiver());
    let (out, took) = run_two(&again, &[("OTEL_EXPORTER_OTLP_ENDPOINT", &endpoint)]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        took < baseline + Duration::from_secs(12),
        "{took:?} against {baseline:?} without an exporter"
    );
    assert_eq!(lines_with(&log_text(&again), "OTLP export failed"), 1);
}

#[test]
fn issue_800_quitting_the_terminal_ui_sends_the_journey_that_was_still_going() {
    let home = home();
    let dir = home.path().join("proj/.busfactory/routes");
    std::fs::create_dir_all(&dir).unwrap();
    let text = "[live]\npermission_mode = \"default\"\n\n[[stop]]\nid = \"work\"\ndriver = \"explore\"\nruntime = \"cli.claude\"\nlive = true\nprompt = '''wait: go\n{{input}}'''\n";
    std::fs::write(dir.join("alpha.toml"), text).unwrap();
    let mut t = Terminal::open(program(&home, &["route", "approve", "alpha"]), 200, 60);
    t.shows("Type yes to approve");
    t.keys("yes\r");
    assert!(t.ended(), "{}", t.text());

    let (port, seen) = receiver();
    let mut c = program(&home, &[]);
    c.env(
        "OTEL_EXPORTER_OTLP_ENDPOINT",
        format!("http://127.0.0.1:{port}"),
    );
    let mut t = Terminal::open(c, 140, 44);
    t.until("the first paint", |s| s.lines().count() > 20);
    t.keys("/route run alpha one");
    t.shows("/route run alpha one");
    t.keys("\r");
    let began = Instant::now();
    while !log(home.path()).iter().any(|l| l["did"] == "waiting") {
        assert!(
            began.elapsed() < terminal::PATIENCE,
            "the stop never waited"
        );
        std::thread::sleep(Duration::from_millis(40));
    }
    assert!(
        seen.lock().unwrap().is_empty(),
        "nothing is sent while it is going"
    );
    t.keys("\u{3}");
    std::thread::sleep(Duration::from_millis(300));
    t.keys("\u{3}");
    t.shows("Quit busfactory?");
    t.keys("\u{3}");
    t.ended();

    let (id, _) = journey_dir(&home);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "{seen:?}");
    let spans = spans_of(&seen[0]);
    let trace = format!("{:032x}", id.as_u128());
    assert!(spans.iter().all(|s| s["traceId"] == trace.as_str()));
    let work: Vec<&Value> = spans
        .iter()
        .filter(|s| attr(s, "busfactory.stop").is_some_and(|v| v["stringValue"] == "work"))
        .collect();
    assert_eq!(work.len(), 1, "{spans:?}");
}
