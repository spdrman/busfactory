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

const TEST: &str = "tests::journey_800_3::relay_main";

#[test]
fn relay_main() {
    use std::io::Read;
    let line = |r: &mut BufReader<std::io::Stdin>| {
        let mut l = String::new();
        (r.read_line(&mut l).unwrap_or(0) > 0).then_some(l)
    };
    if let Ok(link) = std::env::var("BF_RELAY_LINK") {
        let client = JourneyClient::new(PathBuf::from(link));
        let mut input = BufReader::new(std::io::stdin());
        while let Some(l) = line(&mut input) {
            let ask: Value = serde_json::from_str(&l).unwrap();
            let shown = match client.ask(ask) {
                Ok(v) => json!({"ok": true, "result": v}),
                Err(e) => json!({"ok": false, "error": e}),
            };
            println!("RELAY {shown}");
        }
        return;
    }
    let Ok(socket) = std::env::var("BF_RELAY_SOCKET") else {
        return;
    };
    let mut stream = UnixStream::connect(socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut answers = BufReader::new(stream.try_clone().unwrap());
    let mut input = BufReader::new(std::io::stdin());
    while let Some(l) = line(&mut input) {
        let _ = stream.write_all(l.as_bytes());
        let mut got = String::new();
        let rr = answers.read_line(&mut got);
        if rr.unwrap_or(0) == 0 {
            println!("RELAY EOF");
            let _ = std::io::stdout().flush();
            return;
        }
        println!("RELAY {}", got.trim_end());
        let _ = std::io::stdout().flush();
    }
    let _ = std::io::stdin().read(&mut [0u8; 1]);
}

struct Peer {
    cli: Child,
    stdin: std::process::ChildStdin,
    out: BufReader<std::process::ChildStdout>,
}

impl Peer {
    fn spawn(env: (&str, &Path)) -> Self {
        let exe = std::env::current_exe().unwrap();
        let mut cli = Command::new("/bin/sh")
            .arg("-c")
            .arg("\"$0\" --exact \"$1\" --nocapture --test-threads=1; true")
            .arg(exe)
            .arg(TEST)
            .env(env.0, env.1)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = cli.stdin.take().unwrap();
        let out = BufReader::new(cli.stdout.take().unwrap());
        Self { cli, stdin, out }
    }

    fn pid(&self) -> u32 {
        self.cli.id()
    }

    fn send(&mut self, v: Value) -> Value {
        let _ = writeln!(self.stdin, "{v}");
        let _ = self.stdin.flush();
        loop {
            let mut line = String::new();
            if self.out.read_line(&mut line).unwrap_or(0) == 0 {
                return Value::Null;
            }
            if let Some(at) = line.find("RELAY ") {
                return serde_json::from_str(line[at + 6..].trim_end()).unwrap_or(Value::Null);
            }
        }
    }

    fn hello(&mut self, token: &str) -> Value {
        self.send(json!({"hello": 1, "token": token}))
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.cli.kill();
        let _ = self.cli.wait();
    }
}

fn through(socket: &Path) -> Peer {
    Peer::spawn(("BF_RELAY_SOCKET", socket))
}

fn admitted(link: &JourneyLink) -> Peer {
    let mut peer = through(&link.socket());
    link.bind(peer.pid());
    assert_eq!(peer.hello(&token(link))["ok"], true);
    peer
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
    let mut peer = through(&link.socket());
    let answer = peer.hello(&token(&link));
    assert!(refused(&answer), "{answer}");
    assert!(j.asked.lock().unwrap().is_empty());
}

#[test]
fn issue_800_3_a_process_below_the_cli_with_its_token_is_answered_and_the_cli_is_named() {
    let j = journey();
    let (link, cli) = j.open(&[]);
    let mut peer = admitted(&link);
    let got = peer.send(json!({"id": 1, "ask": "note", "text": "reading the tests"}));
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
    let mut peer = through(&a.socket());
    a.bind(peer.pid());
    b.bind(peer.pid());
    let answer = peer.hello(&token(&b));
    assert!(refused(&answer), "{answer}");
    let after = peer.send(json!({"id": 1, "ask": "status"}));
    assert!(refused(&after), "{after}");
    assert!(j.asked.lock().unwrap().is_empty());
}

#[test]
fn issue_800_3_the_right_token_from_a_process_outside_the_cli_is_refused() {
    let mut j = journey();
    let (link, _) = j.open(&[]);
    let elsewhere = j.outsider();
    link.bind(elsewhere);
    let mut peer = through(&link.socket());
    let answer = peer.hello(&token(&link));
    assert!(refused(&answer), "{answer}");
    assert!(
        answer["error"]
            .as_str()
            .unwrap()
            .contains("not a process of this CLI"),
        "{answer}"
    );
    let after = peer.send(json!({"id": 1, "ask": "status"}));
    assert!(refused(&after), "{after}");
    assert!(j.asked.lock().unwrap().is_empty());
}

#[test]
fn issue_800_3_a_wrong_or_missing_hello_is_refused() {
    let j = journey();
    let (link, _) = j.open(&[]);
    let mut peer = through(&link.socket());
    link.bind(peer.pid());
    let answer = peer.hello(&"0".repeat(64));
    assert!(refused(&answer), "{answer}");
    let mut second = through(&link.socket());
    let got = second.send(json!({"id": 1, "ask": "status"}));
    assert!(refused(&got), "{got}");
    assert!(j.asked.lock().unwrap().is_empty());
}

#[test]
fn issue_800_3_an_ask_with_a_field_it_does_not_know_never_reaches_the_journey() {
    let j = journey();
    let (link, _) = j.open(&[]);
    let mut peer = admitted(&link);
    for bad in [
        json!({"id": 1, "ask": "note", "text": "x", "journey": "other"}),
        json!({"id": 2, "ask": "status", "cli": "other"}),
        json!({"id": 3, "ask": "start", "route": "fix"}),
        json!({"id": 4, "ask": "approve"}),
        json!({"id": 5, "ask": "note"}),
        json!({"id": 6, "ask": "result", "completed": "yes", "summary": "x"}),
        json!({"id": 7}),
    ] {
        let got = peer.send(bad.clone());
        assert!(refused(&got), "{bad}: {got}");
    }
    assert!(j.asked.lock().unwrap().is_empty());
}

#[test]
fn issue_800_3_the_sizes_of_a_note_a_question_and_a_result_are_held() {
    let j = journey();
    let (link, _) = j.open(&[]);
    let mut peer = admitted(&link);
    let too = [
        json!({"id": 1, "ask": "note", "text": "a\nb"}),
        json!({"id": 2, "ask": "note", "text": "x".repeat(300)}),
        json!({"id": 3, "ask": "gate", "question": "x".repeat(5000)}),
        json!({"id": 4, "ask": "gate", "question": ""}),
        json!({"id": 5, "ask": "result", "completed": true, "summary": "x".repeat(24 * 1024 + 1)}),
    ];
    for bad in too {
        let got = peer.send(bad.clone());
        assert!(refused(&got), "{}", bad["id"]);
    }
    let fine = peer.send(
        json!({"id": 6, "ask": "result", "completed": true, "summary": "x".repeat(24 * 1024)}),
    );
    assert_eq!(fine["ok"], true, "{}", fine["error"]);
    assert_eq!(j.asked.lock().unwrap().len(), 1);
}

#[test]
fn issue_800_3_the_first_result_counts_and_after_it_there_is_nothing_more() {
    let j = journey();
    let (link, cli) = j.open(&[]);
    let mut peer = admitted(&link);
    let first = peer.send(json!({"id": 1, "ask": "result", "completed": true, "summary": "done"}));
    assert_eq!(first["ok"], true, "{first}");
    let second = peer.send(json!({"id": 2, "ask": "result", "completed": false, "summary": "no"}));
    assert_eq!(second["ok"], true, "{second}");
    assert!(
        second["result"]["message"]
            .as_str()
            .unwrap()
            .contains("already"),
        "{second}"
    );
    let next = peer.send(json!({"id": 3, "ask": "next_stop"}));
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
            cli,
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
    let mut peer = admitted(&link);
    let got = peer.send(json!({"id": 1, "ask": "gate", "question": "may I delete the table?"}));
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
    let mut peer = admitted(&link);
    let got = peer.send(json!({"id": 1, "ask": "status"}));
    assert!(refused(&got), "{got}");
    assert!(got["error"].as_str().unwrap().contains("journey"), "{got}");
}

#[test]
fn issue_800_3_the_client_asks_through_the_files_of_the_link() {
    let j = journey();
    let (link, _) = j.open(&[]);
    let mut peer = Peer::spawn(("BF_RELAY_LINK", link.link_file()));
    link.bind(peer.pid());
    let got = peer.send(json!({"ask": "status"}));
    assert_eq!(got["ok"], true, "{got}");
    assert!(
        got["result"]["saw"].as_str().unwrap().contains("Status"),
        "{got}"
    );
    let bad = peer.send(json!({"ask": "note", "text": "x", "journey": "y"}));
    assert_eq!(bad["ok"], false);
    assert!(!bad["error"].as_str().unwrap().is_empty());
}

#[test]
fn issue_800_3_the_client_does_not_hand_its_token_to_a_file_others_can_read() {
    let j = journey();
    let (link, _) = j.open(&[]);
    std::fs::set_permissions(link.token_file(), std::fs::Permissions::from_mode(0o640)).unwrap();
    let mut peer = Peer::spawn(("BF_RELAY_LINK", link.link_file()));
    link.bind(peer.pid());
    let got = peer.send(json!({"ask": "status"}));
    assert!(got["error"].as_str().unwrap().contains("private"), "{got}");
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
    let mut wrong = through(&op.socket());
    assert!(refused(&wrong.hello(&"0".repeat(64))));
    let token = std::fs::read_to_string(op.token_file()).unwrap();
    let mut peer = through(&op.socket());
    let answer = peer.hello(token.trim());
    assert_eq!(answer["ok"], true, "{answer}");
    for other in ["start", "approve", "resume", "status", "note"] {
        let got = peer.send(json!({"id": 1, "op": other}));
        assert!(refused(&got), "{other}: {got}");
    }
    let extra = peer.send(json!({"id": 2, "op": "stop", "journey": "other"}));
    assert!(refused(&extra), "{extra}");
    assert!(rx.try_recv().is_err());
    Operator::stop(&j.dir, journey_id).unwrap();
    assert_eq!(j._rt.block_on(rx.recv()), Some(journey_id));
    drop(op);
    assert!(Operator::going(&j.dir).is_empty());
    assert!(Operator::stop(&j.dir, journey_id).is_err());
}

#[test]
fn issue_800_a_call_after_the_link_went_quiet_connects_again_and_loses_nothing() {
    let j = journey();
    let (link, cli) = j.open(&[]);
    link.idle(Duration::from_millis(200));
    let mut peer = Peer::spawn(("BF_RELAY_LINK", link.link_file()));
    link.bind(peer.pid());
    assert_eq!(peer.send(json!({"ask": "status"}))["ok"], true);
    std::thread::sleep(Duration::from_millis(700));
    let late = peer.send(json!({"ask": "result", "completed": true, "summary": "done"}));
    assert_eq!(late["ok"], true, "{late}");
    let results: Vec<(Uuid, Ask)> = j.asked.lock().unwrap()[1..].to_vec();
    let once = Ask::Result {
        completed: true,
        summary: "done".into(),
    };
    assert_eq!(results, [(cli, once)]);
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(peer.send(json!({"ask": "status"}))["ok"], true);
}
