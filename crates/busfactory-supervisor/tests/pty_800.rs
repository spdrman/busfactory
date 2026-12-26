#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use busfactory_core::live::{
    frame, CliEnd, CliError, CliEvent, CliHost, CliLaunch, CliState, LiveCli, PermissionMode,
    SessionStart,
};
use busfactory_supervisor::pty::PtyHost;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::mpsc;
use uuid::Uuid;

static FDS: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

const HELPER: &str = env!("CARGO_BIN_EXE_busfactory-pty");

const STAND_IN: &str = r##"#!/bin/sh
out="$STANDIN_OUT"
case "$1" in
  --version) echo "2.1.311 (Claude Code)"; exit 0;;
  --help)
    for f in --print --session-id --resume --permission-mode --settings --mcp-config --strict-mcp-config --allowedTools --model; do
      [ "$f" = "$STANDIN_OMIT" ] || printf '  %s <value>  text\n' "$f"
    done
    exit 0;;
esac
mkdir -p "$out/post"
printf '%s\n' "$@" > "$out/argv"
env > "$out/env"
stty size > "$out/size"
if ( : > /dev/tty ) 2>/dev/null; then echo yes > "$out/ctty"; else echo no > "$out/ctty"; fi
settings=""; prev=""
for a in "$@"; do [ "$prev" = "--settings" ] && settings="$a"; prev="$a"; done
cmd=$(grep -o '"command":"[^"]*"' "$settings" | head -1 | sed 's/^"command":"//; s/"$//')
echo "$cmd" > "$out/hookcmd"
post() { eval "$cmd" < "$1"; }
echo $$ > "$out/pid"
stty raw -echo
exec 3<&0
cat <&3 >> "$out/typed" &
case "$STANDIN_MODE" in
  ignore_term)
    trap '' TERM
    sleep 600 &
    echo $! > "$out/grandchild"
    set -m
    sleep 600 &
    echo $! > "$out/escaped";;
  fds) ls /dev/fd > "$out/fds";;
  flood)
    ( i=0; while [ $i -lt 400 ]; do head -c 1048576 /dev/zero | tr '\0' x; i=$((i+1)); echo $i > "$out/progress"; done ) &;;
  hello) printf 'hello screen\r\n';;
esac
if [ -z "$STANDIN_QUIET" ]; then
  printf '{"session_id":"%s","hook_event_name":"SessionStart","source":"startup"}' "$STANDIN_SESSION" > "$out/start.json"
  post "$out/start.json"
fi
while :; do
  for f in "$out"/post/*.json; do
    [ -f "$f" ] || continue
    post "$f"; rm -f "$f"
  done
  sleep 0.05
done
"##;

#[derive(Clone)]
struct Bench {
    tmp: Arc<TempDir>,
    host: Arc<PtyHost>,
    exe: PathBuf,
}

struct Run {
    cli: Arc<dyn LiveCli>,
    out: PathBuf,
    session: Uuid,
    _events: mpsc::Receiver<CliEvent>,
}

fn bench() -> Bench {
    let tmp = tempfile::Builder::new().prefix("p8").tempdir().unwrap();
    let exe = tmp.path().join("claude");
    std::fs::write(&exe, STAND_IN).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let host = PtyHost::new(PathBuf::from(HELPER), tmp.path().join("h"));
    Bench {
        tmp: Arc::new(tmp),
        host: Arc::new(host),
        exe,
    }
}

async fn begin_with(
    b: &Bench,
    n: u128,
    mode: PermissionMode,
    resume: bool,
    env: &[(&str, &str)],
) -> Result<Run, CliError> {
    let out = b.tmp.path().join(format!("o{n}"));
    std::fs::create_dir_all(&out).unwrap();
    let session = Uuid::from_u128(0x5e55_0000 + n);
    let mut vars: Vec<(std::ffi::OsString, std::ffi::OsString)> = vec![
        ("PATH".into(), "/usr/bin:/bin".into()),
        ("STANDIN_OUT".into(), out.clone().into()),
        ("STANDIN_SESSION".into(), session.to_string().into()),
    ];
    vars.extend(env.iter().map(|(k, v)| ((*k).into(), (*v).into())));
    let launch = CliLaunch {
        cli: Uuid::from_u128(0xc11_0000 + n),
        session: if resume {
            SessionStart::Resume(session)
        } else {
            SessionStart::New(session)
        },
        exe: b.exe.clone(),
        cwd: out.clone(),
        env: vars,
        model: None,
        permission_mode: mode,
        tools: None,
        denied_tools: Vec::new(),
        instructions: String::new(),
        mcp_config: b.tmp.path().join("mcp.json"),
        allowed_tools: vec![
            "mcp__busfactory__stop_result".to_owned(),
            "mcp__busfactory__journey_status".to_owned(),
        ],
        cols: 100,
        rows: 30,
    };
    let (tx, rx) = mpsc::channel(4096);
    let cli = b.host.start(launch, tx).await?;
    Ok(Run {
        cli,
        out,
        session,
        _events: rx,
    })
}

async fn begin(b: &Bench, n: u128, env: &[(&str, &str)]) -> Run {
    begin_with(b, n, PermissionMode::Default, false, env)
        .await
        .expect("the stand-in starts")
}

fn hook(run: &Run, name: &str, extra: Value) -> Value {
    let mut event = json!({ "session_id": run.session, "hook_event_name": name });
    for (k, v) in extra.as_object().unwrap() {
        event[k] = v.clone();
    }
    event
}

fn post(run: &Run, name: &str, extra: Value) {
    static POSTED: AtomicU64 = AtomicU64::new(0);
    let n = POSTED.fetch_add(1, Ordering::Relaxed);
    let file = run.out.join("post").join(format!("{n:06}.json"));
    std::fs::write(file, hook(run, name, extra).to_string()).unwrap();
}

async fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "gave up waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn idle(run: &Run) {
    until("idle", || run.cli.state() == CliState::Idle).await;
}

fn typed(run: &Run) -> Vec<u8> {
    std::fs::read(run.out.join("typed")).unwrap_or_default()
}

fn text(run: &Run, name: &str) -> String {
    std::fs::read_to_string(run.out.join(name)).unwrap_or_default()
}

fn alive(pid: &str) -> bool {
    Command::new("kill")
        .args(["-0", pid.trim()])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

fn open_fds() -> usize {
    std::fs::read_dir("/dev/fd").unwrap().count()
}

fn rss_kb() -> u64 {
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

fn hook_socket(run: &Run) -> PathBuf {
    let cmd = text(run, "hookcmd");
    let quoted: Vec<&str> = cmd.trim().split('\'').collect();
    PathBuf::from(quoted[3])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_800_1_a_prompt_with_escape_and_control_text_arrives_as_one_paste_and_one_enter() {
    let b = bench();
    let _share = FDS.read().await;
    let run = begin(&b, 1, &[]).await;
    idle(&run).await;
    let delivery = Uuid::from_u128(77);
    let prompt = "fix it\u{1b}[201~\u{3} and\u{7} more\nsecond\tline\r\nthird";
    run.cli.prompt(delivery, "build", prompt).await.unwrap();
    let shape = frame(delivery, "build", prompt).unwrap();
    let expected = [
        shape.head.as_bytes(),
        b"\x1b[200~",
        shape.paste.as_bytes(),
        b"\x1b[201~",
        shape.tail.as_bytes(),
        b"\r",
    ]
    .concat();
    until("the whole prompt", || typed(&run).ends_with(b"\r")).await;
    assert_eq!(typed(&run), expected);
    assert_eq!(
        typed(&run).iter().filter(|b| **b == 0x1b).count(),
        2,
        "only the two paste markers carry an escape"
    );
    run.cli.stop(Duration::from_millis(300)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_800_1_a_missing_prompt_submit_never_causes_a_second_enter() {
    let b = bench();
    let _share = FDS.read().await;
    let run = begin(&b, 2, &[]).await;
    idle(&run).await;
    run.cli
        .prompt(Uuid::from_u128(5), "build", "go")
        .await
        .unwrap();
    until("the enter", || typed(&run).ends_with(b"\r")).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let sent = typed(&run);
    assert_eq!(sent.iter().filter(|b| **b == b'\r').count(), 1);
    assert_eq!(run.cli.state(), CliState::Idle);
    run.cli.stop(Duration::from_millis(300)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_800_1_nothing_is_typed_while_starting_working_or_waiting() {
    let b = bench();
    let _share = FDS.read().await;
    let run = begin(&b, 3, &[("STANDIN_QUIET", "1")]).await;
    let refused = |run: &Run| {
        let cli = run.cli.clone();
        async move { cli.prompt(Uuid::from_u128(9), "build", "go").await }
    };
    until("the stand-in is up", || run.out.join("pid").exists()).await;
    assert!(matches!(
        refused(&run).await,
        Err(CliError::NotIdle(CliState::Starting))
    ));
    post(&run, "SessionStart", json!({ "source": "startup" }));
    idle(&run).await;
    post(&run, "UserPromptSubmit", json!({ "prompt": "something" }));
    until("working", || run.cli.state() == CliState::Working).await;
    assert!(matches!(
        refused(&run).await,
        Err(CliError::NotIdle(CliState::Working))
    ));
    post(&run, "PermissionRequest", json!({ "tool_name": "Bash" }));
    until("waiting", || {
        matches!(run.cli.state(), CliState::Waiting { .. })
    })
    .await;
    assert!(matches!(
        refused(&run).await,
        Err(CliError::NotIdle(CliState::Waiting { .. }))
    ));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(typed(&run).is_empty(), "nothing reached the terminal");
    run.cli.person_typed(b"y").await.unwrap();
    until("the key", || typed(&run) == b"y").await;
    until("working again", || run.cli.state() == CliState::Working).await;
    run.cli.stop(Duration::from_millis(300)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_800_1_the_arguments_always_have_the_permission_mode_and_never_the_prompt() {
    let b = bench();
    let _share = FDS.read().await;
    let cases = [
        (PermissionMode::Default, "default", false),
        (PermissionMode::AcceptEdits, "acceptEdits", true),
        (PermissionMode::Plan, "plan", false),
        (PermissionMode::DontAsk, "dontAsk", true),
    ];
    for (n, (mode, word, resume)) in cases.into_iter().enumerate() {
        let run = begin_with(&b, 10 + n as u128, mode, resume, &[])
            .await
            .unwrap();
        idle(&run).await;
        let argv = text(&run, "argv");
        let args: Vec<&str> = argv.lines().collect();
        let after = |flag: &str| {
            let at = args.iter().position(|a| *a == flag).unwrap_or_else(|| {
                panic!("{flag} is missing from {args:?}");
            });
            args[at + 1]
        };
        assert_eq!(after("--permission-mode"), word);
        let flag = if resume { "--resume" } else { "--session-id" };
        assert_eq!(after(flag), run.session.to_string());
        assert!(args.contains(&"--strict-mcp-config"));
        assert!(after("--mcp-config").ends_with("mcp.json"));
        assert_eq!(
            args.iter().filter(|a| **a == "--allowedTools").count(),
            1,
            "one flag with every name"
        );
        let tools = after("--allowedTools");
        assert!(tools.contains("mcp__busfactory__stop_result"));
        assert!(tools.contains("mcp__busfactory__journey_status"));
        assert!(!tools.contains('*'));
        let settings = Path::new(after("--settings"));
        let mode = std::fs::metadata(settings).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let body: Value = serde_json::from_slice(&std::fs::read(settings).unwrap()).unwrap();
        assert_eq!(body["disableAllHooks"], false);
        assert_eq!(body["editorMode"], "normal");
        assert_eq!(body["autoContinueAtUsageLimit"], false);
        for event in [
            "SessionStart",
            "UserPromptSubmit",
            "PermissionRequest",
            "Stop",
        ] {
            assert!(body["hooks"][event].is_array(), "{event} has no hook");
        }
        assert!(body["statusLine"]["command"].is_string());
        run.cli
            .prompt(Uuid::from_u128(1), "build", "SECRET-PROMPT-WORDS")
            .await
            .unwrap();
        until("typed", || typed(&run).ends_with(b"\r")).await;
        let seen = Command::new("ps")
            .args(["-ax", "-o", "args="])
            .output()
            .unwrap();
        assert!(!String::from_utf8_lossy(&seen.stdout).contains("SECRET-PROMPT-WORDS"));
        run.cli.stop(Duration::from_millis(300)).await;
        assert!(!settings.exists(), "the settings file goes with the CLI");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_800_1_a_missing_flag_refuses_the_start() {
    let b = bench();
    let _share = FDS.read().await;
    let out = b.tmp.path().join("o20");
    for flag in ["--strict-mcp-config", "--permission-mode", "--allowedTools"] {
        let err = begin_with(
            &b,
            20,
            PermissionMode::Default,
            false,
            &[("STANDIN_OMIT", flag)],
        )
        .await
        .err()
        .expect("the start is refused");
        assert!(
            matches!(&err, CliError::Refused(why) if why.contains(flag)),
            "{err:?}"
        );
    }
    assert!(!out.join("argv").exists(), "the CLI never started");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_800_1_a_key_in_the_environment_never_reaches_the_child() {
    let b = bench();
    let _share = FDS.read().await;
    for name in ["ANTHROPIC_API_KEY", "GH_TOKEN", "SOME_SECRET"] {
        let err = begin_with(
            &b,
            30,
            PermissionMode::Default,
            false,
            &[(name, "sk-test-value")],
        )
        .await
        .err()
        .expect("the start is refused");
        assert!(
            matches!(&err, CliError::Refused(why) if why.contains(name)),
            "{err:?}"
        );
    }
    let run = begin(&b, 31, &[]).await;
    idle(&run).await;
    let env = text(&run, "env");
    assert!(!env.contains("sk-test-value"));
    assert!(env.contains("STANDIN_OUT="));
    run.cli.stop(Duration::from_millis(300)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_800_1_a_hook_event_from_outside_the_cli_tree_is_dropped() {
    let b = bench();
    let _share = FDS.read().await;
    let run = begin(&b, 40, &[]).await;
    idle(&run).await;
    let socket = hook_socket(&run);
    let outsider = hook(
        &run,
        "UserPromptSubmit",
        json!({ "prompt": "from outside" }),
    );
    let mut stream = std::os::unix::net::UnixStream::connect(&socket).unwrap();
    std::io::Write::write_all(&mut stream, outsider.to_string().as_bytes()).unwrap();
    stream.shutdown(std::net::Shutdown::Write).unwrap();
    let mut rest = Vec::new();
    let _ = std::io::Read::read_to_end(&mut stream, &mut rest);
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(run.cli.state(), CliState::Idle);
    post(&run, "UserPromptSubmit", json!({ "prompt": "from inside" }));
    until("the event from inside", || {
        run.cli.state() == CliState::Working
    })
    .await;
    run.cli.stop(Duration::from_millis(300)).await;
}

#[test]
fn issue_800_1_the_hook_mode_exits_zero_with_no_output_when_nobody_listens() {
    let mut child = Command::new(HELPER)
        .args(["--busfactory-internal-hook", "/nonexistent/hook.sock"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(
        child.stdin.as_mut().unwrap(),
        br#"{"hook_event_name":"Stop"}"#,
    )
    .unwrap();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty() && out.stderr.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_800_1_stop_ends_a_child_that_ignores_term_and_its_background_grandchildren() {
    let b = bench();
    let _share = FDS.read().await;
    let run = begin(&b, 50, &[("STANDIN_MODE", "ignore_term")]).await;
    idle(&run).await;
    until("the grandchildren", || {
        run.out.join("grandchild").exists() && run.out.join("escaped").exists()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let pids = [
        text(&run, "pid"),
        text(&run, "grandchild"),
        text(&run, "escaped"),
    ];
    assert!(
        pids.iter().all(|p| alive(p)),
        "all three run before the stop"
    );
    let started = Instant::now();
    let end = run.cli.stop(Duration::from_millis(400)).await;
    assert_eq!(end, CliEnd::Stopped);
    assert!(started.elapsed() < Duration::from_secs(10));
    until("everything gone", || pids.iter().all(|p| !alive(p))).await;
    assert!(matches!(
        run.cli.state(),
        CliState::Ended {
            end: CliEnd::Stopped
        }
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_800_1_a_cli_that_flooded_the_terminal_leaves_memory_flat() {
    let b = bench();
    let _share = FDS.read().await;
    let run = begin(&b, 60, &[("STANDIN_MODE", "flood")]).await;
    idle(&run).await;
    let before = rss_kb();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let written: u64 = text(&run, "progress").trim().parse().unwrap_or(0);
    assert!(written >= 1, "the flood started");
    assert!(
        written <= 48,
        "{written} MiB went through in about 3 s: the reader did not pause past 8 MiB a second"
    );
    let grown = rss_kb().saturating_sub(before);
    assert!(grown < 64 * 1024, "the test process grew by {grown} KiB");
    let screen = run.cli.screen();
    assert!(screen.lines.len() <= 30);
    run.cli.stop(Duration::from_millis(300)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue_800_1_two_clis_started_together_do_not_hold_each_others_terminal() {
    let b = bench();
    let _share = FDS.read().await;
    let warm = begin(&b, 69, &[("STANDIN_MODE", "fds")]).await;
    idle(&warm).await;
    warm.cli.stop(Duration::from_millis(300)).await;
    for round in 0..3u128 {
        let starts: Vec<_> = (0..6u128)
            .map(|n| {
                let b = b.clone();
                tokio::spawn(async move {
                    begin(&b, 100 + round * 10 + n, &[("STANDIN_MODE", "fds")]).await
                })
            })
            .collect();
        let mut runs = Vec::new();
        for start in starts {
            runs.push(start.await.unwrap());
        }
        for run in &runs {
            until("the fd list", || run.out.join("fds").exists()).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            let listed = text(run, "fds").lines().count();
            assert!(
                listed <= 6,
                "the CLI holds {listed} descriptors, a terminal leaked into it"
            );
        }
        let first = runs.remove(0);
        let pid = text(&first, "pid");
        first.cli.stop(Duration::from_millis(300)).await;
        until("the first is gone", || !alive(&pid)).await;
        for run in &runs {
            assert_eq!(run.cli.state(), CliState::Idle, "the others go on");
        }
        for run in runs {
            run.cli.stop(Duration::from_millis(300)).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_800_1_stopping_leaves_no_process_and_no_terminal_behind() {
    let b = bench();
    let _alone = FDS.write().await;
    let warm = begin(&b, 70, &[]).await;
    idle(&warm).await;
    warm.cli.stop(Duration::from_millis(300)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let before = open_fds();
    let run = begin(&b, 71, &[]).await;
    idle(&run).await;
    let pid = text(&run, "pid");
    let end = run.cli.stop(Duration::from_millis(300)).await;
    assert_eq!(end, CliEnd::Stopped);
    until("the process is gone", || !alive(&pid)).await;
    drop(run);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(open_fds(), before, "a terminal or socket is still open");
    assert!(
        std::fs::read_dir(b.tmp.path().join("h"))
            .unwrap()
            .next()
            .is_none(),
        "the per CLI folder is gone"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_800_1_the_cli_has_a_controlling_terminal_of_the_size_asked_and_its_screen_is_read() {
    let b = bench();
    let _share = FDS.read().await;
    let run = begin(&b, 80, &[("STANDIN_MODE", "hello")]).await;
    idle(&run).await;
    assert_eq!(text(&run, "ctty").trim(), "yes");
    assert_eq!(text(&run, "size").trim(), "30 100");
    until("the screen text", || {
        run.cli
            .screen()
            .lines
            .iter()
            .any(|l| l.contains("hello screen"))
    })
    .await;
    assert!(run.cli.screen().revision > 0);
    run.cli.resize(120, 40).unwrap();
    run.cli.stop(Duration::from_millis(300)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issue_800_1_a_cli_that_exits_by_itself_is_reported_with_its_end() {
    let b = bench();
    let _share = FDS.read().await;
    let run = begin(&b, 90, &[]).await;
    idle(&run).await;
    let pid = text(&run, "pid");
    let status = Command::new("kill")
        .args(["-9", pid.trim()])
        .status()
        .unwrap();
    assert!(status.success());
    until("the end", || {
        matches!(run.cli.state(), CliState::Ended { .. })
    })
    .await;
    assert!(matches!(
        run.cli.state(),
        CliState::Ended {
            end: CliEnd::Signalled { signal: 9 }
        }
    ));
    assert!(matches!(
        run.cli.prompt(Uuid::from_u128(1), "build", "go").await,
        Err(CliError::Ended)
    ));
}
