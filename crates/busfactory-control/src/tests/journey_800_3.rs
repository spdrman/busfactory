//! #800.3: the link of one live CLI to its journey. Which CLI is asking comes from the connection:
//! its own socket, its own token and a peer below the CLI's process.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};

use busfactory_core::live::{Ask, Asked, LiveCap};
use busfactory_mcp::JourneyAsk;
use uuid::Uuid;

use super::*;
use crate::{JourneyClient, JourneyLink, Operator};

struct Journey {
    _run: tempfile::TempDir,
    _rt: tokio::runtime::Runtime,
    dir: PathBuf,
    asked: Arc<Mutex<Vec<(Uuid, Ask)>>>,
    gone: Option<Child>,
}

impl Drop for Journey {
    fn drop(&mut self) {
        if let Some(c) = &mut self.gone {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn parent() -> u32 {
    std::os::unix::process::parent_id()
}

fn journey() -> Journey {
    let (run, dir) = sessions();
    let dir = dir.with_file_name("journeys");
    Journey {
        _run: run,
        _rt: runtime(),
        dir,
        asked: Arc::default(),
        gone: None,
    }
}

impl Journey {
    fn open(&self, caps: &[LiveCap]) -> (JourneyLink, Uuid) {
        let cli = Uuid::now_v7();
        let (tx, rx) = mpsc::channel(8);
        let seen = self.asked.clone();
        self._rt.spawn(async move {
            let mut rx: mpsc::Receiver<Asked> = rx;
            while let Some(Asked { cli, ask, reply }) = rx.recv().await {
                seen.lock().unwrap().push((cli, ask.clone()));
                let _ = reply.send(match ask {
                    Ask::Gate { .. } => Ok(json!({"answer": "yes"})),
                    other => Ok(json!({"saw": format!("{other:?}")})),
                });
            }
        });
        let _in = self._rt.enter();
        (
            JourneyLink::open(&self.dir, cli, caps, tx).expect("the link opens"),
            cli,
        )
    }

    fn outsider(&mut self) -> u32 {
        let child = Command::new("sleep")
            .arg("300")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        self.gone = Some(child);
        pid
    }
}

fn hello(socket: &Path, token: &str) -> (UnixStream, BufReader<UnixStream>, Value) {
    let mut s = UnixStream::connect(socket).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    writeln!(s, "{}", json!({"hello": 1, "token": token})).unwrap();
    let mut r = BufReader::new(s.try_clone().unwrap());
    let mut line = String::new();
    r.read_line(&mut line).unwrap();
    let answer = serde_json::from_str(&line).unwrap_or(Value::Null);
    (s, r, answer)
}

fn say(s: &mut UnixStream, r: &mut BufReader<UnixStream>, v: Value) -> Value {
    let _ = writeln!(s, "{v}");
    let mut line = String::new();
    let _ = r.read_line(&mut line);
    serde_json::from_str(&line).unwrap_or(Value::Null)
}

fn token(link: &JourneyLink) -> String {
    std::fs::read_to_string(link.token_file())
        .unwrap()
        .trim()
        .to_owned()
}

fn refused(answer: &Value) -> bool {
    answer["ok"] != true
}

#[test]
fn issue_800_3_the_link_makes_a_private_socket_token_and_config_and_hides_the_token() {
    let j = journey();
    let (link, _) = j.open(&[LiveCap::DepotRead]);
    assert_eq!(mode(&link.socket()), 0o600);
    assert_eq!(mode(&link.token_file()), 0o600);
    assert_eq!(mode(&j.dir), 0o700);
    let token = token(&link);
    assert_eq!(token.len(), 64);
    for file in [link.mcp_config().to_owned(), link.link_file().to_owned()] {
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains(&token), "{}", file.display());
    }
    assert!(!format!("{link:?}").contains(&token));
    let config: Value =
        serde_json::from_str(&std::fs::read_to_string(link.mcp_config()).unwrap()).unwrap();
    let servers = config["mcpServers"].as_object().unwrap();
    assert_eq!(servers.len(), 1);
    let server = &servers["busfactory"];
    assert_eq!(server["args"][0], "mcp");
    assert_eq!(server["args"][1], "--journey-link");
    assert_eq!(server["args"][2], link.link_file().to_str().unwrap());
    assert_eq!(server["args"].as_array().unwrap().len(), 3);
    assert!(server.get("env").is_none());
    let linked: Value =
        serde_json::from_str(&std::fs::read_to_string(link.link_file()).unwrap()).unwrap();
    assert_eq!(linked["caps"], json!(["depot_read"]));
}

#[test]
fn issue_800_3_nothing_is_answered_before_the_cli_is_bound_to_a_process() {
    let j = journey();
    let (link, _) = j.open(&[]);
    let (_s, _r, answer) = hello(&link.socket(), &token(&link));
    assert!(refused(&answer), "{answer}");
    assert!(j.asked.lock().unwrap().is_empty());
}

#[test]
fn issue_800_3_a_process_below_the_cli_with_its_token_is_answered_and_the_cli_is_named() {
    let j = journey();
    let (link, cli) = j.open(&[]);
    link.bind(parent());
    let (mut s, mut r, answer) = hello(&link.socket(), &token(&link));
    assert_eq!(answer["ok"], true, "{answer}");
    let got = say(
        &mut s,
        &mut r,
        json!({"id": 1, "ask": "note", "text": "reading the tests"}),
    );
    assert_eq!(got["ok"], true, "{got}");
    assert_eq!(got["id"], 1);
    assert_eq!(
        *j.asked.lock().unwrap(),
        [(
            cli,
            Ask::Note {
                text: "reading the tests".into()
            }
        )]
    );
}

#[test]
fn issue_800_3_the_token_of_another_cli_is_refused_and_asks_nothing() {
    let j = journey();
    let (a, _) = j.open(&[]);
    let (b, _) = j.open(&[]);
    a.bind(parent());
    b.bind(parent());
    let (mut s, mut r, answer) = hello(&a.socket(), &token(&b));
    assert!(refused(&answer), "{answer}");
    let after = say(&mut s, &mut r, json!({"id": 1, "ask": "status"}));
    assert!(refused(&after), "{after}");
    assert!(j.asked.lock().unwrap().is_empty());
}

#[test]
fn issue_800_3_the_right_token_from_a_process_outside_the_cli_is_refused() {
    let mut j = journey();
    let (link, _) = j.open(&[]);
    let elsewhere = j.outsider();
    link.bind(elsewhere);
    let (mut s, mut r, answer) = hello(&link.socket(), &token(&link));
    assert!(refused(&answer), "{answer}");
    let after = say(&mut s, &mut r, json!({"id": 1, "ask": "status"}));
    assert!(refused(&after), "{after}");
    assert!(j.asked.lock().unwrap().is_empty());
}

#[test]
fn issue_800_3_a_wrong_or_missing_hello_is_refused() {
    let j = journey();
    let (link, _) = j.open(&[]);
    link.bind(parent());
    let (_s, _r, answer) = hello(&link.socket(), &"0".repeat(64));
    assert!(refused(&answer), "{answer}");
    let mut s = UnixStream::connect(link.socket()).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut r = BufReader::new(s.try_clone().unwrap());
    let got = say(&mut s, &mut r, json!({"id": 1, "ask": "status"}));
    assert!(refused(&got), "{got}");
    assert!(j.asked.lock().unwrap().is_empty());
}

#[test]
fn issue_800_3_an_ask_with_a_field_it_does_not_know_never_reaches_the_journey() {
    let j = journey();
    let (link, _) = j.open(&[]);
    link.bind(parent());
    let (mut s, mut r, _) = hello(&link.socket(), &token(&link));
    for bad in [
        json!({"id": 1, "ask": "note", "text": "x", "journey": "other"}),
        json!({"id": 2, "ask": "status", "cli": "other"}),
        json!({"id": 3, "ask": "start", "route": "fix"}),
        json!({"id": 4, "ask": "approve"}),
        json!({"id": 5, "ask": "note"}),
        json!({"id": 6, "ask": "result", "completed": "yes", "summary": "x"}),
        json!({"id": 7}),
    ] {
        let got = say(&mut s, &mut r, bad.clone());
        assert!(refused(&got), "{bad}: {got}");
    }
    assert!(j.asked.lock().unwrap().is_empty());
}

#[test]
fn issue_800_3_the_sizes_of_a_note_a_question_and_a_result_are_held() {
    let j = journey();
    let (link, _) = j.open(&[]);
    link.bind(parent());
    let (mut s, mut r, _) = hello(&link.socket(), &token(&link));
    let too = [
        json!({"id": 1, "ask": "note", "text": "a\nb"}),
        json!({"id": 2, "ask": "note", "text": "x".repeat(300)}),
        json!({"id": 3, "ask": "gate", "question": "x".repeat(5000)}),
        json!({"id": 4, "ask": "gate", "question": ""}),
        json!({"id": 5, "ask": "result", "completed": true, "summary": "x".repeat(64 * 1024 + 1)}),
    ];
    for bad in too {
        let got = say(&mut s, &mut r, bad.clone());
        assert!(refused(&got), "{bad}");
    }
    let fine = say(
        &mut s,
        &mut r,
        json!({"id": 6, "ask": "result", "completed": true, "summary": "x".repeat(64 * 1024)}),
    );
    assert_eq!(fine["ok"], true, "{fine}");
    assert_eq!(j.asked.lock().unwrap().len(), 1);
}

#[test]
fn issue_800_3_the_first_result_counts_and_after_it_there_is_nothing_more() {
    let j = journey();
    let (link, _) = j.open(&[]);
    link.bind(parent());
    let (mut s, mut r, _) = hello(&link.socket(), &token(&link));
    let first = say(
        &mut s,
        &mut r,
        json!({"id": 1, "ask": "result", "completed": true, "summary": "done"}),
    );
    assert_eq!(first["ok"], true);
    let second = say(
        &mut s,
        &mut r,
        json!({"id": 2, "ask": "result", "completed": false, "summary": "no"}),
    );
    assert_eq!(second["ok"], true);
    assert!(
        second["result"]["message"]
            .as_str()
            .unwrap()
            .contains("already"),
        "{second}"
    );
    let next = say(&mut s, &mut r, json!({"id": 3, "ask": "next_stop"}));
    assert!(
        next["result"]["message"]
            .as_str()
            .unwrap()
            .contains("nothing more"),
        "{next}"
    );
    assert_eq!(
        *j.asked.lock().unwrap(),
        [(
            j.asked.lock().unwrap()[0].0,
            Ask::Result {
                completed: true,
                summary: "done".into()
            }
        )]
    );
}

#[test]
fn issue_800_3_a_gate_answer_that_takes_too_long_becomes_a_pending_reply() {
    let j = journey();
    let cli = Uuid::now_v7();
    let (tx, mut rx) = mpsc::channel::<Asked>(1);
    let slow = Arc::new(Mutex::new(None));
    let keep = slow.clone();
    j._rt.spawn(async move {
        while let Some(asked) = rx.recv().await {
            *keep.lock().unwrap() = Some(asked.reply);
        }
    });
    let link = {
        let _in = j._rt.enter();
        JourneyLink::open(&j.dir, cli, &[], tx).unwrap()
    };
    link.gate_wait(Duration::from_millis(200));
    link.bind(parent());
    let (mut s, mut r, _) = hello(&link.socket(), &token(&link));
    let got = say(
        &mut s,
        &mut r,
        json!({"id": 1, "ask": "gate", "question": "may I delete the table?"}),
    );
    assert_eq!(got["ok"], true, "{got}");
    assert_eq!(got["result"]["pending"], true, "{got}");
    let reply = slow.lock().unwrap().take().unwrap();
    assert!(reply.send(Ok(json!("late"))).is_err());
}

#[test]
fn issue_800_3_a_journey_that_is_gone_is_said_so() {
    let j = journey();
    let cli = Uuid::now_v7();
    let (tx, rx) = mpsc::channel::<Asked>(1);
    drop(rx);
    let link = {
        let _in = j._rt.enter();
        JourneyLink::open(&j.dir, cli, &[], tx).unwrap()
    };
    link.bind(parent());
    let (mut s, mut r, _) = hello(&link.socket(), &token(&link));
    let got = say(&mut s, &mut r, json!({"id": 1, "ask": "status"}));
    assert!(refused(&got), "{got}");
    assert!(got["error"].as_str().unwrap().contains("journey"), "{got}");
}

#[test]
fn issue_800_3_the_client_asks_through_the_files_of_the_link() {
    let j = journey();
    let (link, _) = j.open(&[]);
    link.bind(parent());
    let client = JourneyClient::new(link.link_file().to_owned());
    let got = client.ask(json!({"ask": "status"})).unwrap();
    assert!(got["saw"].as_str().unwrap().contains("Status"), "{got}");
    let err = client
        .ask(json!({"ask": "note", "text": "x", "journey": "y"}))
        .unwrap_err();
    assert!(!err.is_empty());
}

#[test]
fn issue_800_3_the_client_does_not_hand_its_token_to_a_file_others_can_read() {
    let j = journey();
    let (link, _) = j.open(&[]);
    link.bind(parent());
    std::fs::set_permissions(link.token_file(), std::fs::Permissions::from_mode(0o640)).unwrap();
    let client = JourneyClient::new(link.link_file().to_owned());
    assert!(client
        .ask(json!({"ask": "status"}))
        .unwrap_err()
        .contains("private"));
    assert!(j.asked.lock().unwrap().is_empty());
}

#[test]
fn issue_800_3_dropping_the_link_removes_its_files_and_nothing_else() {
    let j = journey();
    let (keep, _) = j.open(&[]);
    let (gone, _) = j.open(&[]);
    let files = [
        gone.socket(),
        gone.token_file(),
        gone.link_file().to_owned(),
        gone.mcp_config().to_owned(),
    ];
    drop(gone);
    for f in files {
        assert!(!f.exists(), "{}", f.display());
    }
    assert!(keep.socket().exists() && keep.token_file().exists());
}

#[test]
fn issue_800_3_the_operator_socket_takes_stop_and_nothing_else() {
    let j = journey();
    let journey_id = Uuid::now_v7();
    let (tx, mut rx) = mpsc::channel::<Uuid>(4);
    let op = {
        let _in = j._rt.enter();
        Operator::open(&j.dir, journey_id, "fix", tx).unwrap()
    };
    assert_eq!(mode(&op.socket()), 0o600);
    assert_eq!(Operator::going(&j.dir), [(journey_id, "fix".to_owned())]);
    let (mut s, mut r, answer) = hello(&op.socket(), "0".repeat(64).as_str());
    assert!(refused(&answer));
    let _ = (&mut s, &mut r);
    let token = std::fs::read_to_string(op.token_file()).unwrap();
    let (mut s, mut r, answer) = hello(&op.socket(), token.trim());
    assert_eq!(answer["ok"], true, "{answer}");
    for other in ["start", "approve", "resume", "status", "note"] {
        let got = say(&mut s, &mut r, json!({"id": 1, "op": other}));
        assert!(refused(&got), "{other}: {got}");
    }
    assert!(rx.try_recv().is_err());
    Operator::stop(&j.dir, journey_id).unwrap();
    assert_eq!(j._rt.block_on(rx.recv()), Some(journey_id));
    drop(op);
    assert!(Operator::going(&j.dir).is_empty());
    assert!(Operator::stop(&j.dir, journey_id).is_err());
}
