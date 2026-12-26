#![cfg(unix)]
#![allow(dead_code)]

mod common;
#[path = "common/stand_in.rs"]
mod stand_in_claude;
#[path = "common/terminal.rs"]
mod terminal;

use std::process::Command;
use std::time::{Duration, Instant};

use busfactory_testkit::{xdg_temp, Xdg};
use common::command;
use stand_in_claude::{install, only_path};
use terminal::{Terminal, PATIENCE};

const HELP: &str = r##"#!/bin/sh
case "$1" in
  --version) echo "2.1.311 (Claude Code)"; exit 0;;
  --help) for f in --session-id --resume --permission-mode --settings --mcp-config --strict-mcp-config --allowedTools --model --tools --disallowedTools --append-system-prompt; do printf '  %s <value>  text\n' "$f"; done; exit 0;;
esac
"##;

const DETACHING: &str = r##"trap '' HUP TERM INT
echo $$ >> "$HOME/pids"
sh -c 'trap "" HUP TERM; echo $$ >> "$HOME/pids"; while :; do sleep 1; done' &
setsid -f sh -c 'trap "" HUP TERM; echo $$ >> "$HOME/pids"; while :; do sleep 1; done'
while :; do sleep 1; done
"##;

const WIDE_AND_BUSY: &str = r##"n=0
while :; do
  printf '漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂漢字🙂'
  n=$((n+1)); echo $n > "$HOME/beat"
  [ $((n%7)) = 0 ] && printf '\033[K\r\n'
  sleep 0.02
done
"##;

const WINDOW: &str = r##"import pty, os, sys, time, select, fcntl, termios, struct
pid, fd = pty.fork()
if pid == 0:
    os.execvp(sys.argv[1], sys.argv[1:])
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack('HHHH', 45, 140, 0, 0))
open(os.environ['HOME'] + '/bf', 'w').write(str(pid))
def pump(seconds):
    end = time.time() + seconds
    while time.time() < end:
        ready, _, _ = select.select([fd], [], [], 0.1)
        if ready:
            os.read(fd, 65536)
pump(4)
os.write(fd, b'/route run alpha one\r')
pump(6)
os.close(fd)
open(os.environ['HOME'] + '/closed', 'w').write('x')
time.sleep(60)
"##;

fn home() -> Xdg {
    let home = xdg_temp();
    install(home.path());
    std::fs::create_dir_all(home.path().join("proj")).unwrap();
    home
}

fn program(home: &Xdg, args: &[&str]) -> Command {
    let mut c = command(home.path());
    c.args(args).env("PATH", only_path(home.path()));
    c
}

fn ready(home: &Xdg, name: &str) {
    ready_with(home, name, "");
}

fn ready_with(home: &Xdg, name: &str, limits: &str) {
    let dir = home.path().join("proj/.busfactory/routes");
    std::fs::create_dir_all(&dir).unwrap();
    let text = format!("{limits}[live]\npermission_mode = \"default\"\n\n[[stop]]\nid = \"work\"\ndriver = \"explore\"\nruntime = \"cli.claude\"\nlive = true\nprompt = '''{{{{input}}}}'''\n");
    std::fs::write(dir.join(format!("{name}.toml")), text).unwrap();
    let mut t = Terminal::open(program(home, &["route", "approve", name]), 200, 60);
    t.shows("Type yes to approve");
    t.keys("yes\r");
    assert!(t.ended(), "{}", t.text());
}

fn tui(home: &Xdg) -> Terminal {
    let mut t = Terminal::open(program(home, &[]), 140, 44);
    t.until("the first paint", |s| s.lines().count() > 20);
    t
}

fn start(t: &mut Terminal, name: &str, input: &str) {
    t.keys(&format!("/route run {name} {input}"));
    t.shows(&format!("/route run {name} {input}"));
    t.keys("\r");
}

fn wait_for<T>(what: &str, mut look: impl FnMut() -> Option<T>) -> T {
    let began = Instant::now();
    loop {
        if let Some(found) = look() {
            return found;
        }
        assert!(began.elapsed() < PATIENCE, "never: {what}");
        std::thread::sleep(Duration::from_millis(40));
    }
}

fn claude(home: &Xdg, body: &str) {
    std::fs::write(home.path().join("bin/claude"), format!("{HELP}{body}")).unwrap();
}

fn pids(home: &Xdg) -> Vec<String> {
    std::fs::read_to_string(home.path().join("pids"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn running(all: &[String]) -> Vec<String> {
    all.iter()
        .filter(|p| {
            let shown = Command::new("ps")
                .args(["-p", p, "-o", "stat="])
                .output()
                .unwrap();
            let state = String::from_utf8_lossy(&shown.stdout);
            !state.trim().is_empty() && !state.trim().starts_with('Z')
        })
        .cloned()
        .collect()
}

fn kill_all(pids: &[String]) {
    for pid in pids {
        let _ = Command::new("kill").args(["-KILL", pid]).status();
    }
}

#[test]
#[ignore = "this is the stand-in for the claude program, the tests start it"]
fn stand_in() {
    if std::env::var_os("STAND_IN_ARGS").is_some() {
        stand_in_claude::run();
        std::process::exit(0);
    }
}

#[test]
fn issue_800_7_closing_the_window_ends_every_process_of_the_cli() {
    let home = home();
    ready(&home, "alpha");
    claude(&home, DETACHING);
    let script = home.path().join("window.py");
    std::fs::write(&script, WINDOW).unwrap();
    let base = program(&home, &[]);
    let mut window = Command::new("/usr/bin/python3");
    window
        .arg("-I")
        .arg(&script)
        .arg(base.get_program())
        .args(base.get_args())
        .env_clear();
    if let Some(dir) = base.get_current_dir() {
        window.current_dir(dir);
    }
    for (k, v) in base.get_envs().filter_map(|(k, v)| Some((k, v?))) {
        window.env(k, v);
    }
    let mut window = window.env("TERM", "xterm-256color").spawn().unwrap();
    wait_for("the window closed", || {
        home.path().join("closed").exists().then_some(())
    });
    let all = wait_for("the three processes", || {
        let all = pids(&home);
        (all.len() == 3).then_some(all)
    });
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(20) && !running(&all).is_empty() {
        std::thread::sleep(Duration::from_millis(100));
    }
    let left = running(&all);
    kill_all(&left);
    let busfactory = std::fs::read_to_string(home.path().join("bf")).unwrap();
    kill_all(&[busfactory]);
    let _ = window.kill();
    let _ = window.wait();
    assert!(
        left.is_empty(),
        "20 s after the window closed these of the CLI's processes still ran: {left:?} of {all:?}"
    );
}

#[test]
fn issue_800_3_resizing_the_window_while_the_cli_prints_wide_text_never_freezes_it() {
    let home = home();
    ready(&home, "alpha");
    claude(&home, WIDE_AND_BUSY);
    let beat = || -> u64 {
        std::fs::read_to_string(home.path().join("beat"))
            .unwrap_or_default()
            .trim()
            .parse()
            .unwrap_or(0)
    };
    let mut t = tui(&home);
    start(&mut t, "alpha", "one");
    wait_for("the first beats", || (beat() > 20).then_some(()));
    t.keys("\u{1b}2");
    t.shows("Up/Down CLI");
    for step in 0..40u16 {
        t.resize(140 - (step * 7) % 61, 45 - step % 9);
        std::thread::sleep(Duration::from_millis(150));
        assert!(
            t.child.try_wait().unwrap().is_none(),
            "busfactory ended after {step} resizes"
        );
    }
    let mark = beat();
    wait_for("the CLI goes on after the resizes", || {
        (beat() > mark + 50).then_some(())
    });
    assert!(t.child.try_wait().unwrap().is_none());
}

#[test]
fn issue_800_a_cli_that_will_not_stop_freezes_nothing_and_keeps_its_place_until_it_is_gone() {
    let home = home();
    let config = home.path().join(".config/busfactory");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "[limits]\nmax_clis_per_account = 1\n",
    )
    .unwrap();
    ready_with(&home, "alpha", "[limits]\nmax_wall_seconds = 3\n\n");
    ready(&home, "beta");
    claude(&home, DETACHING);
    let mut t = tui(&home);
    start(&mut t, "alpha", "one");
    let first = wait_for("the first three processes", || {
        let all = pids(&home);
        (all.len() == 3).then_some(all)
    });
    start(&mut t, "beta", "two");
    t.shows("3 beta");
    t.keys("\u{1b}3");
    t.shows("work waits");
    let mut slowest = Duration::ZERO;
    let all = loop {
        let began = Instant::now();
        t.keys("\u{1b}2");
        t.until("alpha is in front", |s| s.contains("[2 alpha"));
        t.keys("\u{1b}3");
        t.until("beta is in front", |s| s.contains("[3 beta"));
        slowest = slowest.max(began.elapsed());
        let all = pids(&home);
        if all.len() > 3 {
            break all;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let early = running(&first);
    assert!(
        slowest < Duration::from_secs(2),
        "a tab switch took {slowest:?}"
    );
    t.keys("\u{3}");
    t.shows("Quit busfactory?");
    t.keys("\u{3}");
    let began = Instant::now();
    t.ended();
    let took = began.elapsed();
    let left = running(&pids(&home));
    kill_all(&left);
    assert!(early.is_empty(), "{early:?} still ran beside {all:?}");
    assert!(left.is_empty(), "{left:?} still ran after quitting");
    assert!(took < Duration::from_secs(20), "quitting took {took:?}");
}
