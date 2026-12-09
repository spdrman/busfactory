//! The two texts: the list and one tapped session. The CLI and the TUI both print these.
//! `list` and `tap` are Claude Code's; `list_with` and `tap_with` add Codex to them.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use busfactory_core::Redactor;
use busfactory_trace::view::{self, clean, Filter, Recorded};

use crate::agents::{self, Session};
use crate::client::{Claude, Client};
use crate::codex::Codex;
use crate::others::{Kind, Other};
use crate::{intent, tap, transcript, Env};

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn live(
    env: &Env,
    lister: &dyn Fn() -> Result<Vec<u8>, String>,
    redactor: &Redactor,
) -> Result<Vec<Session>, String> {
    let claude = Claude {
        config: &env.config,
        lister,
    };
    let mut list = claude.discover().unwrap_or_else(|| Ok(Vec::new()))?;
    redact(&mut list, redactor);
    Ok(list)
}

/// Registered secrets go before anything is laid out; the ids stay as they are.
fn redact(list: &mut [Session], redactor: &Redactor) {
    for s in list {
        s.name = redactor.redact(&s.name).into_owned();
        s.cwd = redactor.redact(&s.cwd).into_owned();
    }
}

fn has_tap(root: &Path, id: &str) -> bool {
    tap::valid_id(id) && root.join(id).join("events.jsonl").is_file()
}

/// A session that is not listed any more (or cannot be) but has a tap run on disk.
fn unlisted(id: &str, state: &str) -> Session {
    Session {
        session_id: id.to_owned(),
        job_id: None,
        name: String::new(),
        cwd: String::new(),
        kind: "unknown".into(),
        started_ms: None,
        state: state.into(),
        pid: None,
        version: None,
        socket: None,
    }
}

pub fn list(
    env: &Env,
    lister: &dyn Fn() -> Result<Vec<u8>, String>,
    redactor: &Redactor,
) -> Result<String, String> {
    let sessions = live(env, lister, redactor)?;
    let tapped: Vec<String> = sessions
        .iter()
        .filter(|s| has_tap(&env.taps(), &s.session_id))
        .map(|s| s.session_id.clone())
        .collect();
    let mut out = agents::render_list(&sessions, &tapped, now_ms());
    // What is missing for each session, from the busfactory side (the accept lives in the running
    // busfactory, so it shows as not accepted here).
    for s in sessions.iter().filter(|s| s.state != "gone") {
        let missing = crate::connect::missing(env, s, false);
        out.push_str(&format!(
            "{}  {}\n",
            busfactory_trace::view::clean(&s.session_id, 8),
            if missing.is_empty() {
                "connectable".to_owned()
            } else {
                format!("missing: {}", missing.join(", "))
            }
        ));
    }
    Ok(out)
}

/// One session: header, what each source gives, the graph and timeline `busfactory runs inspect`
/// prints, intent, transcript tail, and what control exists.
pub fn tap(
    env: &Env,
    lister: &dyn Fn() -> Result<Vec<u8>, String>,
    redactor: &Redactor,
    arg: &str,
) -> Result<String, String> {
    let sessions = live(env, lister, redactor)?;
    let gone;
    let s = match agents::resolve(&sessions, arg) {
        Ok(s) => s,
        // No longer listed, but a tap run of that exact id is on disk: show it as gone.
        Err(_) if has_tap(&env.taps(), arg) => {
            gone = unlisted(arg, "gone");
            &gone
        }
        Err(e) => return Err(e),
    };
    let dir = env.taps().join(&s.session_id);
    let rec = has_tap(&env.taps(), &s.session_id)
        .then(|| Recorded::load(&dir).ok())
        .flatten();
    let short: String = s.session_id.chars().take(8).collect();

    let mut out = format!(
        "tap claude {} ({})\nclient: claude   version: {}   state: {}   kind: {}\ncwd: {}\n",
        clean(&s.name, 80),
        clean(&short, 8),
        s.version.as_deref().map_or_else(
            || "unavailable (the list does not carry it)".to_owned(),
            |v| clean(v, 40)
        ),
        clean(&s.state, 20),
        clean(&s.kind, 20),
        clean(&s.cwd, 160),
    );
    out.push_str("sources:\n");
    match &rec {
        Some(r) => out.push_str(&format!(
            "  hooks: {} events, observed (the session posted them; only what happened since the hooks were installed)\n",
            r.events.len()
        )),
        None => out.push_str(
            "  hooks: unavailable (no hook event received for this session; `busfactory sessions hooks install --client claude`, then keep `busfactory sessions tap <id> --follow` running)\n",
        ),
    }
    let tail = tap::transcript_path(&dir)
        .map(|p| transcript::tail(&env.state, &env.config, &p, s.version.as_deref(), redactor));
    let on = transcript::allowed(&env.state);
    match (&tail, on) {
        (_, false) => out.push_str(
            "  transcripts: off (opt in with `busfactory sessions allow-transcripts claude`; the format is internal to Claude Code)\n",
        ),
        (None, true) => out.push_str(
            "  transcripts: on, no transcript path known yet (the first hook event brings it)\n",
        ),
        (Some(t), true) => match &t.status {
            transcript::Status::Tested => out.push_str(
                "  transcripts: on, unstable-format, parsed against a real transcript of this version\n",
            ),
            transcript::Status::UntestedVersion => out.push_str(
                "  transcripts: on, unstable-format, format not verified against a real transcript: shown best effort\n",
            ),
            transcript::Status::Unreadable(why) => {
                out.push_str(&format!("  transcripts: on, refused: {}\n", clean(why, 120)));
            }
            transcript::Status::Off => out.push_str("  transcripts: off\n"),
        },
    }
    out.push_str("  plan and task files: intent, not proof of execution\n");
    let project = Path::new(&s.cwd);
    let managed = crate::control::managed_path();
    let setting = crate::control::inbound(
        &env.config,
        if project.is_absolute() {
            project
        } else {
            std::path::Path::new("/nonexistent")
        },
        Some(&managed),
    );
    out.push_str(&crate::control::status_lines(s, setting));
    out.push('\n');

    match &rec {
        Some(r) => {
            let name = dir
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            out.push_str(&view::graph(r, &name));
            out.push_str(&view::timeline(r, &Filter::default()));
        }
        None => out.push_str("graph and timeline: unavailable (no events yet)\n"),
    }

    let lines = intent::read(&env.config, &s.session_id, s.started_ms, redactor);
    out.push_str("\nintent (what the session wrote down; not proof of execution):\n");
    if lines.is_empty() {
        out.push_str("  unavailable (no plan or task file found for this session)\n");
    }
    for l in &lines {
        out.push_str(&format!("  {l}\n"));
    }

    if let Some(t) = tail.filter(|_| on) {
        if !t.messages.is_empty() {
            out.push_str(
                "\nrecent messages (transcript, read-only, redacted; format is unstable):\n",
            );
            for m in &t.messages {
                out.push_str(&format!("  {m}\n"));
            }
        }
        if t.unknown_variants > 0 {
            out.push_str(&format!(
                "  trace_warning unknown_variant: {} transcript entries or blocks not understood\n",
                t.unknown_variants
            ));
        }
    }
    Ok(out)
}

/// `list`, with the Codex threads under it when Codex is on this machine. A client that cannot be
/// asked gets one line saying why; it does not hide the other one's rows.
pub fn list_with(
    env: &Env,
    lister: &dyn Fn() -> Result<Vec<u8>, String>,
    codex: Option<&Codex>,
    redactor: &Redactor,
) -> Result<String, String> {
    let claude = list(env, lister, redactor);
    let Some(codex) = codex.filter(|c| c.home.is_dir()) else {
        return claude;
    };
    match codex.discover().unwrap_or_else(|| Ok(Vec::new())) {
        Ok(mut threads) if !threads.is_empty() => {
            redact(&mut threads, redactor);
            let root = env.state.join("taps").join("codex");
            let mut out = claude.unwrap_or_else(|why| format!("claude: {why}\n"));
            out.push('\n');
            // 13 characters: a Codex id starts with its time, so 8 are often the same.
            out.push_str(&agents::table("codex", &threads, 13, now_ms(), |s| {
                if has_tap(&root, &s.session_id) {
                    "watch (tapped)"
                } else {
                    "watch"
                }
            }));
            Ok(out)
        }
        Ok(_) => claude.map(|t| t + "no live Codex sessions\n"),
        Err(why) => claude.map(|t| format!("{t}{why}\n")),
    }
}

/// `tap`, and when no Claude Code session answers to `arg`, the Codex thread that does.
pub fn tap_with(
    env: &Env,
    lister: &dyn Fn() -> Result<Vec<u8>, String>,
    codex: Option<&Codex>,
    redactor: &Redactor,
    arg: &str,
) -> Result<String, String> {
    let claude = tap(env, lister, redactor, arg);
    let (Err(_), Some(codex)) = (&claude, codex) else {
        return claude;
    };
    let threads = codex.discover().and_then(Result::ok);
    codex_tap(env, threads.as_deref(), redactor, arg).map_or(claude, Ok)
}

/// One Codex thread. `threads` is `None` when the daemon could not be asked. `None` back means no
/// thread and no tap run answers to `arg`.
pub fn codex_tap(
    env: &Env,
    threads: Option<&[Session]>,
    redactor: &Redactor,
    arg: &str,
) -> Option<String> {
    let root = env.state.join("taps").join("codex");
    let mut s = match threads.and_then(|l| agents::resolve(l, arg).ok()) {
        Some(s) => s.clone(),
        None if has_tap(&root, arg) => unlisted(
            arg,
            if threads.is_some() {
                "gone"
            } else {
                "no live view"
            },
        ),
        None => return None,
    };
    redact(std::slice::from_mut(&mut s), redactor);
    let dir = root.join(&s.session_id);
    let rec = has_tap(&root, &s.session_id)
        .then(|| Recorded::load(&dir).ok())
        .flatten();
    let mut out = format!(
        "tap codex {} ({})\nclient: codex   version: {}   state: {}   kind: {}\ncwd: {}\nsources:\n",
        clean(&s.name, 80),
        clean(&s.session_id, 13),
        s.version
            .as_deref()
            .map_or_else(|| "unavailable".to_owned(), |v| clean(v, 40)),
        clean(&s.state, 20),
        clean(&s.kind, 20),
        clean(&s.cwd, 160),
    );
    out.push_str(
        "  app-server: the list and status only, from a daemon that is already running; busfactory does not subscribe to the thread\n",
    );
    match &rec {
        Some(r) => out.push_str(&format!(
            "  hooks: {} events, observed (the session posted them; only what happened since the hooks were trusted)\n",
            r.events.len()
        )),
        None => out.push_str(
            "  hooks: unavailable (no hook event received for this session; `busfactory sessions hooks install --client codex`, trust them with `/hooks` in Codex, then keep `busfactory sessions tap <id> --follow` running)\n",
        ),
    }
    out.push_str(
        "  transcripts: unavailable (the rollout format is not documented, so busfactory does not read it)\n",
    );
    out.push_str(
        "control: watch only (codex steer and interrupt are unverified until a live check); busfactory never answers a permission prompt, changes a setting or types a key\n\n",
    );
    match &rec {
        Some(r) => {
            out.push_str(&view::graph(r, &s.session_id));
            out.push_str(&view::timeline(r, &Filter::default()));
        }
        None => out.push_str("graph and timeline: unavailable (no events yet)\n"),
    }
    out.push_str("\nintent: unavailable (Codex writes no plan or task file busfactory reads)\n");
    Some(out)
}

/// `base` (the Claude Code and Codex list) with the other clients under it (#348). Every row says
/// it is watch only; a client with no list gets one line saying why.
pub fn others_list(
    base: Result<String, String>,
    others: &[Other],
    redactor: &Redactor,
) -> Result<String, String> {
    if others.is_empty() {
        return base;
    }
    let mut out = base.unwrap_or_else(|why| format!("claude: {why}\n"));
    for o in others {
        let name = o.name();
        let way = o.kind.watch_only();
        match o.discover() {
            None => out.push_str(&format!(
                "\n{name}: nothing ({}); it has no documented way in\n",
                o.kind.no_list().unwrap_or("no documented list")
            )),
            Some(Err(why)) => out.push_str(&format!("\n{}\n", clean(&why, 200))),
            Some(Ok(list)) if list.is_empty() => {
                out.push_str(&format!("\nno {name} sessions listed\n"))
            }
            Some(Ok(mut list)) => {
                redact(&mut list, redactor);
                out.push('\n');
                // 16 characters: a Kimi id starts with `session_`.
                out.push_str(&agents::table(name, &list, 16, now_ms(), |_| way));
            }
        }
    }
    Ok(out)
}

/// The client and session `arg` names: one of their lists has it, or a tap run of that exact id is
/// on disk.
pub fn find_other<'a>(env: &Env, others: &'a [Other], arg: &str) -> Option<(&'a Other, Session)> {
    let listed = others.iter().find_map(|o| {
        let list = o.discover()?.ok()?;
        agents::resolve(&list, arg).ok().map(|s| (o, s.clone()))
    });
    listed.or_else(|| {
        others
            .iter()
            .find(|o| has_tap(&env.state.join("taps").join(o.name()), arg))
            .map(|o| (o, unlisted(arg, "gone")))
    })
}

/// `find_other` and `other_text`.
pub fn other_tap(env: &Env, others: &[Other], redactor: &Redactor, arg: &str) -> Option<String> {
    find_other(env, others, arg).map(|(o, s)| other_text(env, o, s, redactor))
}

/// One session of one of the other clients.
pub fn other_text(env: &Env, o: &Other, mut s: Session, redactor: &Redactor) -> String {
    let name = o.name();
    let root = env.state.join("taps").join(name);
    redact(std::slice::from_mut(&mut s), redactor);
    let rec = has_tap(&root, &s.session_id)
        .then(|| Recorded::load(&root.join(&s.session_id)).ok())
        .flatten();
    let mut out = format!(
        "tap {name} ({})\nclient: {name}   state: {}   kind: {}\ncwd: {}\nsources:\n  list: the saved sessions; busfactory cannot tell which one a terminal has open\n",
        clean(&s.session_id, 64),
        clean(&s.state, 20),
        clean(&s.kind, 20),
        clean(&s.cwd, 160),
    );
    match &rec {
        Some(r) => out.push_str(&format!(
            "  hooks: {} events, observed (the session posted them; only what happened since the hooks were installed)\n",
            r.events.len()
        )),
        None if o.observe().is_some() => out.push_str(&format!(
            "  hooks: unavailable (no hook event received for this session; `busfactory sessions hooks install --client {name}`, then keep `busfactory sessions tap <id> --follow` running)\n"
        )),
        None => out.push_str(&format!(
            "  hooks: unavailable (busfactory knows no documented hooks for {name})\n"
        )),
    }
    if o.kind == Kind::Gemini {
        out.push_str(
            "  gemini sends no tool call id: starts and ends are paired by busfactory (inferred)\n",
        );
    }
    out.push_str(&format!(
        "  transcripts: unavailable (busfactory does not read them for {name})\ncontrol: {}; busfactory never answers a permission prompt, changes a setting or types a key\n\n",
        o.kind.watch_only()
    ));
    match &rec {
        Some(r) => {
            out.push_str(&view::graph(r, &s.session_id));
            out.push_str(&view::timeline(r, &Filter::default()));
        }
        None => out.push_str("graph and timeline: unavailable (no events yet)\n"),
    }
    out.push_str("\nintent: unavailable (busfactory reads no plan or task file of this client)\n");
    out
}
