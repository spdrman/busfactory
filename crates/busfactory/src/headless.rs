//! `busfactory run`: the startup steps, then the headless loop (02 section 7 step 8). Each `Msg` the
//! lead run sends goes through the Elm loop and out as one NDJSON line with `--json` (06 section
//! 2), the last being `SessionEnd` with the exit code, or as plain text without it.

use std::collections::{HashMap, HashSet};
use std::io::{IsTerminal, Write};
use std::time::{Duration, SystemTime};

use busfactory_core::persist::fs::{create_private_dir, write_private};
use busfactory_core::replay::{msg_to_json, replay_hash};
use busfactory_core::{
    BusfactoryError, CredentialError, Decision, Msg, PermissionId, Redactor, Roster, RouteEnded,
    ShiftError, ShiftErrorKind, ShiftId, ShiftMail, ShiftResult, ShiftStatus,
};
use busfactory_provider::{ProviderError, ProviderErrorKind};
use tokio::time::Instant;

use crate::cli::{Global, RunArgs};
use crate::control::{Control, Line};
use crate::events::{self, Events};
use crate::plain::Plain;
use crate::signals::Signal;
use crate::startup::{self, not_ready, Ctx};
use crate::term;

/// Returns the process exit code.
pub fn run(global: Global, mut args: RunArgs, redactor: Redactor) -> Result<u8, BusfactoryError> {
    let start = crate::start::Start::load(&global, &mut args)?;
    if let Some(code) = crate::run_plan::gate(&start, &global, &args)? {
        return Ok(code);
    }
    if let Some(name) = args.route.as_ref().filter(|_| args.ask_approval) {
        crate::journey_cmd::ensure_approved(&start, &global, name, &redactor)?;
    }
    if global.expect.is_some() {
        crate::start::pause_after_compare();
    }
    let json = global.json;
    let mut ctx = Ctx::new(global, args, redactor);
    ctx.start = Some(start);
    let started = startup::start(startup::steps(), &mut ctx)?;
    let driven = drive(&mut ctx);
    let verdict = verdict(ctx.finished.as_ref(), ctx.interrupted).and_then(|()| {
        let name = ctx.run.route.as_deref();
        let called = ctx.route_tool.as_ref().zip(name);
        called.map_or(Ok(()), |(tool, name)| {
            route_verdict(name, tool.last_call(name))
        })
    });
    let code = verdict
        .as_ref()
        .map_or_else(BusfactoryError::exit_code, |_| 0);
    let session = ctx.session.as_ref().map(|s| s.id.to_string());
    let stopped = startup::stop(started, &mut ctx);
    if let Some(id) = session.filter(|_| json) {
        // The last line of a session, after the steps are stopped so the shift task has flushed
        // everything it was going to and the transfer of the end of the session is on disk.
        // `transfer` is that file, relative to the project, or null when none was written.
        let transfer = ctx.continuity.as_ref().and_then(|c| {
            let path = c.ended.as_ref()?;
            Some(
                path.strip_prefix(&c.layout.project)
                    .unwrap_or(path)
                    .to_path_buf(),
            )
        });
        let mut line = serde_json::json!({
            "type": "SessionEnd",
            "t": events::rfc3339(SystemTime::now()),
            "session": id,
            "exit_code": code,
            "transfer": transfer,
            "cost_usd": ctx.run_cost.as_ref().map(|run| run.spent()),
        });
        ctx.redactor.redact_json(&mut line);
        let _ = writeln!(std::io::stdout().lock(), "{line}");
    }
    driven?;
    verdict?;
    stopped?;
    Ok(0)
}

fn route_verdict(
    route: &str,
    called: Option<Result<Option<RouteEnded>, String>>,
) -> Result<(), BusfactoryError> {
    let ended = match called {
        None => {
            return Err(BusfactoryError::Denied(format!(
                "route {route} was not started"
            )))
        }
        Some(Err(why)) => return Err(BusfactoryError::Denied(why)),
        Some(Ok(None)) => return Ok(()),
        Some(Ok(Some(ended))) => ended,
    };
    let id = ended.journey;
    match ended.state.as_str() {
        "completed" => Ok(()),
        "cancelled" => Err(BusfactoryError::Interrupted),
        "failed" => Err(ShiftError {
            kind: ShiftErrorKind::Tool,
            message: format!("journey {id} of route {route} failed"),
            retryable: false,
        }
        .into()),
        state => {
            let why = ended
                .held
                .unwrap_or_else(|| format!("look at it, then busfactory route resume {id}"));
            Err(BusfactoryError::NeedsPerson(format!(
                "journey {id} of route {route} is {state}: {why}"
            )))
        }
    }
}

/// How a finished (or interrupted) lead shift maps to an error and so to an exit code
/// (06 section 3). `Ok` is a shift that ended `Completed`.
pub fn verdict(result: Option<&ShiftResult>, interrupted: bool) -> Result<(), BusfactoryError> {
    let Some(r) = result else {
        return Err(if interrupted {
            BusfactoryError::Interrupted
        } else {
            ShiftError {
                kind: ShiftErrorKind::Internal,
                message: "the shift ended without a result".into(),
                retryable: false,
            }
            .into()
        });
    };
    let failure = |fallback: &str| {
        r.error.clone().unwrap_or(ShiftError {
            kind: ShiftErrorKind::Internal,
            message: fallback.into(),
            retryable: false,
        })
    };
    match r.status {
        ShiftStatus::Completed => Ok(()),
        ShiftStatus::Cancelled if interrupted => Err(BusfactoryError::Interrupted),
        ShiftStatus::Cancelled => Err(failure("cancelled").into()),
        // A shift stopped by its token or cost budget keeps its text (`Partial`) but exits 8.
        ShiftStatus::Partial
            if r.error
                .as_ref()
                .is_some_and(|e| e.kind == ShiftErrorKind::Budget) =>
        {
            Err(BusfactoryError::Budget(failure("budget exceeded").message))
        }
        // A rejected credential is exit 4 even when the shift kept some text.
        ShiftStatus::Partial
            if r.error.as_ref().is_some_and(|e| {
                matches!(e.kind, ShiftErrorKind::Auth | ShiftErrorKind::Quota)
            }) =>
        {
            Err(CredentialError::ShiftRejected(failure("credential rejected").message).into())
        }
        ShiftStatus::Partial => Err(failure("ended with a partial result").into()),
        ShiftStatus::Denied => Err(BusfactoryError::Denied(
            r.error
                .as_ref()
                .map_or("run denied".into(), |e| e.message.clone()),
        )),
        ShiftStatus::Failed => {
            let e = failure("failed");
            Err(match e.kind {
                ShiftErrorKind::Provider => {
                    ProviderError::new(ProviderErrorKind::Unknown, e.message).into()
                }
                ShiftErrorKind::Auth | ShiftErrorKind::Quota => {
                    CredentialError::ShiftRejected(e.message).into()
                }
                ShiftErrorKind::ContentFilter => {
                    ProviderError::new(ProviderErrorKind::ContentFilter, e.message).into()
                }
                ShiftErrorKind::Budget => BusfactoryError::Budget(e.message),
                ShiftErrorKind::Denied => BusfactoryError::Denied(e.message),
                ShiftErrorKind::Tool | ShiftErrorKind::Internal => e.into(),
            })
        }
        _ => Err(failure("the shift did not reach a final state").into()),
    }
}

/// What the loop does with each `Msg`: print it, remember it for `--record`, keep track of the
/// permission prompts that are open, and commit it. These vary together per message.
struct Pump<'a> {
    json: bool,
    events: Events<'a>,
    plain: Plain<'a>,
    out_color: bool,
    recorded: String,
    finished: Option<ShiftResult>,
    /// The lead: only its end ends the session, its children report through it.
    lead: ShiftId,
    /// Asked for and not yet answered, with the shift that asked.
    pending: HashMap<PermissionId, ShiftId>,
    /// Denied by us because nobody is left to answer (stdin closed).
    auto_denied: HashSet<PermissionId>,
}

impl Pump<'_> {
    fn handle(
        &mut self,
        mut msg: Msg,
        redactor: &Redactor,
        app: &mut busfactory_core::App<busfactory_graph::mini::MiniGraph>,
    ) -> Result<(), BusfactoryError> {
        match &mut msg {
            Msg::PermissionNeeded { request } => {
                self.pending.insert(request.id, request.shift);
            }
            Msg::PermissionDecided { id, reason, .. } => {
                self.pending.remove(id);
                if self.auto_denied.remove(id) {
                    *reason = Some("no tty".into());
                }
            }
            _ => {}
        }
        if self.json {
            let mut out = std::io::stdout().lock();
            for line in self.events.event(&msg, SystemTime::now()) {
                writeln!(out, "{line}")?;
            }
            out.flush()?;
        } else {
            self.plain.show(&msg, self.out_color)?;
        }
        if let Some(mut line) = msg_to_json(&msg) {
            redactor.redact_json(&mut line);
            self.recorded.push_str(&line.to_string());
            self.recorded.push('\n');
        }
        if let Msg::ShiftFinished { shift: run, result } = &msg {
            if *run == self.lead {
                self.finished = Some(result.clone());
            }
        }
        app.step(msg)
    }
}

/// Prints the shift's events until it finishes, or until a signal asks to stop. The first signal
/// cancels the run and gives it `GRACE` to wind down; a second one within `FORCE_WITHIN` of the
/// first stops waiting at once. SIGWINCH is a `Resize`. With `--json` the control channel on
/// stdin answers permission prompts and mails messages to the run.
fn drive(ctx: &mut Ctx) -> Result<(), BusfactoryError> {
    let (Some(rt), Some(app), Some(rx), Some(handle), Some(signals), Some(loaded), Some(writer)) = (
        ctx.rt.as_ref(),
        ctx.app.as_mut(),
        ctx.rx.as_mut(),
        ctx.handle.as_mut(),
        ctx.signals.as_mut(),
        ctx.loaded.as_ref(),
        ctx.writer.as_mut(),
    ) else {
        return Err(not_ready("run"));
    };
    let (redactor, prompt) = (&ctx.redactor, &ctx.prompt);
    let (orch, launcher) = (ctx.orch.as_ref(), ctx.launcher.as_ref());
    // A second signal this soon after the first is a forced quit (06 section 5); a graceful
    // stop may take this long before we give up on the run.
    const FORCE_WITHIN: Duration = Duration::from_secs(2);
    const GRACE: Duration = Duration::from_secs(10);

    let env_no_color = std::env::var("NO_COLOR").ok();
    let term_var = std::env::var("TERM").ok();
    let color =
        |is_tty: bool| term::use_color(is_tty, env_no_color.as_deref(), term_var.as_deref());
    let mut pump = Pump {
        json: ctx.global.json,
        events: Events::new(redactor, loaded.config.limits.result_max_bytes),
        plain: Plain::new(redactor, color(std::io::stderr().is_terminal())),
        out_color: color(std::io::stdout().is_terminal()),
        recorded: String::new(),
        finished: None,
        lead: handle.id,
        pending: HashMap::new(),
        auto_denied: HashSet::new(),
    };
    let mut control = ctx.control.take();
    // Without a channel the run refuses prompts itself ("no tty"); with one, a closed stdin
    // means nobody is left to answer, which we do for it.
    let has_control = control.is_some();
    let mut control_open = has_control;
    let mailbox = handle.mailbox.clone();
    // A prompt goes back to the shift that asked, which may be one of the lead's children.
    let mailbox_of = |run: ShiftId| {
        if run == handle.id {
            return mailbox.clone();
        }
        orch.and_then(|o| o.mailbox(run))
            .unwrap_or_else(|| mailbox.clone())
    };
    let deny = |id: PermissionId, run: ShiftId| {
        mailbox_of(run).try_send(ShiftMail::Permission {
            id,
            decision: Decision::Deny,
        })
    };

    let interrupted = rt.block_on(async {
        let mut interrupted = false;
        let mut first_signal: Option<Instant> = None;
        let mut deadline: Option<Instant> = None;
        // Buffered log lines go out within 2 s even when nothing is happening.
        let mut idle = tokio::time::interval(Duration::from_secs(1));
        // The live numbers for `doctor --session`, every 10 s like `eng:mem`.
        let mut mem = tokio::time::interval(Duration::from_secs(busfactory_core::mem::SAMPLE_SECS));
        loop {
            let timeout = async {
                match deadline {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending().await,
                }
            };
            let next_control = async {
                match control.as_mut() {
                    Some(c) => c.recv().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                msg = rx.recv() => {
                    let Some(msg) = msg else { break };
                    if let Msg::DriversReloaded { defs, .. } = &msg {
                        // The next `assign_driver` offers the new roster and starts from it.
                        if let (Some(o), Some(l)) = (orch, launcher) {
                            o.set_roster(Roster::of(defs.iter()));
                            l.reload(defs);
                        }
                    }
                    let asked = match &msg {
                        Msg::PermissionNeeded { request } if has_control && !control_open => {
                            Some((request.id, request.shift))
                        }
                        _ => None,
                    };
                    let at = SystemTime::now();
                    writer.msg(&msg, at)?;
                    // The prompt on the command line is the lead's; a child has its own.
                    if let Msg::ShiftStarted { shift: run, .. } = &msg {
                        if *run == handle.id {
                            writer.prompt(*run, at, prompt, None)?;
                        }
                    }
                    pump.handle(msg, redactor, app)?;
                    writer.after_step(app)?;
                    if let Some((id, run)) = asked {
                        if deny(id, run).is_ok() {
                            pump.auto_denied.insert(id);
                        }
                    }
                    if pump.finished.is_some() {
                        break;
                    }
                }
                sig = signals.recv() => match sig {
                    Signal::Resize => {
                        let (cols, rows) = term::size();
                        pump.handle(Msg::Resize { cols, rows }, redactor, app)?;
                        writer.after_step(app)?;
                    }
                    Signal::Stop => {
                        let now = Instant::now();
                        interrupted = true;
                        if first_signal.is_some_and(|f| now.duration_since(f) < FORCE_WITHIN) {
                            break;
                        }
                        first_signal = Some(now);
                        deadline = Some(now + GRACE);
                        handle.cancel.cancel();
                    }
                },
                line = next_control, if control_open => match line {
                    Some(Line::Ok(Control::Permission { id, decision })) => {
                        let run = pump.pending.get(&id).copied().unwrap_or(handle.id);
                        let sent = mailbox_of(run).try_send(ShiftMail::Permission { id, decision });
                        if sent.is_err() {
                            eprintln!("busfactory: control: the shift is not taking messages");
                        }
                    }
                    Some(Line::Ok(Control::SendMessage { run, text })) => {
                        let known = run == handle.id || orch.is_some_and(|o| o.mailbox(run).is_some());
                        if !known {
                            eprintln!("busfactory: control: no shift {run} (the lead is {})", handle.id);
                        } else if mailbox_of(run).try_send(ShiftMail::UserMessage(text)).is_err() {
                            eprintln!("busfactory: control: the shift is not taking messages");
                        }
                    }
                    Some(Line::Bad(why)) => eprintln!("busfactory: control: {why}"),
                    Some(Line::Eof) | None => {
                        control_open = false;
                        for (id, run) in pump.pending.iter().map(|(i, r)| (*i, *r)).collect::<Vec<_>>() {
                            if deny(id, run).is_ok() {
                                pump.auto_denied.insert(id);
                            }
                        }
                    }
                },
                _ = idle.tick() => writer.after_step(app)?,
                _ = mem.tick() => writer.memory(app)?,
                () = timeout => break,
            }
        }
        Ok::<_, BusfactoryError>(interrupted)
    })?;
    let _ = std::io::stdout().flush();

    let Pump {
        recorded, finished, ..
    } = pump;
    if finished.is_none() {
        handle.join.abort();
    }
    let _ =
        rt.block_on(async { tokio::time::timeout(Duration::from_secs(2), &mut handle.join).await });
    ctx.finished = finished;
    ctx.interrupted = interrupted;

    if let (Some(dir), Some(_)) = (&ctx.run.record, &ctx.finished) {
        create_private_dir(dir)?;
        write_private(dir.join("msgs.jsonl"), &recorded)?;
        if let Some(accounts) = &ctx.accounts {
            write_private(dir.join("script.ron"), &accounts.script_text)?;
        }
        let hash = replay_hash(&recorded).map_err(BusfactoryError::Usage)?;
        write_private(dir.join("snapshot.hash"), format!("{hash}\n"))?;
        let views =
            busfactory_tui::replay_views(busfactory_graph::mini::MiniGraph::new(), &recorded)
                .map_err(BusfactoryError::Usage)?;
        let views = serde_json::to_string_pretty(&views).expect("views serialise");
        write_private(dir.join("views.json"), format!("{views}\n"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use busfactory_core::{DriverName, ShiftId};
    use busfactory_provider::Usage;

    fn result(status: ShiftStatus, error: Option<ShiftError>) -> ShiftResult {
        ShiftResult {
            shift_id: ShiftId::new(),
            driver: "lead".parse::<DriverName>().unwrap(),
            status,
            turns: 1,
            usage: Usage::default(),
            summary: String::new(),
            summary_file: None,
            duration: Duration::ZERO,
            error,
            worktree: None,
            verified: false,
        }
    }

    fn err(kind: ShiftErrorKind) -> Option<ShiftError> {
        Some(ShiftError {
            kind,
            message: "m".into(),
            retryable: false,
        })
    }

    fn code(r: Option<&ShiftResult>, interrupted: bool) -> u8 {
        verdict(r, interrupted).map_or_else(|e| e.exit_code(), |()| 0)
    }

    #[test]
    fn exit_codes_follow_06_section_3() {
        let c = |s, e| code(Some(&result(s, e)), false);
        assert_eq!(c(ShiftStatus::Completed, None), 0);
        assert_eq!(c(ShiftStatus::Failed, err(ShiftErrorKind::Provider)), 5);
        assert_eq!(c(ShiftStatus::Failed, err(ShiftErrorKind::Auth)), 4);
        assert_eq!(c(ShiftStatus::Partial, err(ShiftErrorKind::Auth)), 4);
        assert_eq!(c(ShiftStatus::Failed, err(ShiftErrorKind::Quota)), 4);
        assert_eq!(c(ShiftStatus::Partial, err(ShiftErrorKind::Quota)), 4);
        assert_eq!(
            c(ShiftStatus::Failed, err(ShiftErrorKind::ContentFilter)),
            5
        );
        assert_eq!(c(ShiftStatus::Denied, None), 6);
        assert_eq!(c(ShiftStatus::Failed, err(ShiftErrorKind::Denied)), 6);
        assert_eq!(c(ShiftStatus::Failed, err(ShiftErrorKind::Budget)), 8);
        assert_eq!(c(ShiftStatus::Failed, err(ShiftErrorKind::Tool)), 10);
        assert_eq!(c(ShiftStatus::Failed, err(ShiftErrorKind::Internal)), 10);
        assert_eq!(c(ShiftStatus::Partial, err(ShiftErrorKind::Provider)), 10);
        assert_eq!(c(ShiftStatus::Partial, err(ShiftErrorKind::Budget)), 8);
        assert_eq!(c(ShiftStatus::Partial, None), 10);
        assert_eq!(c(ShiftStatus::Cancelled, None), 10);
    }

    #[test]
    fn issue_800_a_route_that_did_not_complete_is_never_a_0() {
        let id = uuid::Uuid::from_u128(1);
        let ended = |state: &str| {
            Some(Ok(Some(RouteEnded {
                journey: id,
                state: state.to_owned(),
                held: None,
            })))
        };
        let code = |called| route_verdict("fix", called).map_or_else(|e| e.exit_code(), |()| 0);
        assert_eq!(code(ended("completed")), 0);
        assert_eq!(code(Some(Ok(None))), 0);
        assert_eq!(code(ended("failed")), 10);
        assert_eq!(code(ended("cancelled")), 7);
        for waits in ["waiting_approval", "requires_reconciliation", "interrupted"] {
            assert_eq!(code(ended(waits)), 9, "{waits}");
        }
        assert_eq!(code(Some(Err("it is running".to_owned()))), 6);
        assert_eq!(code(None), 6);
    }

    #[test]
    fn a_signal_makes_it_7_unless_the_run_still_completed() {
        assert_eq!(code(Some(&result(ShiftStatus::Cancelled, None)), true), 7);
        assert_eq!(code(None, true), 7);
        assert_eq!(code(None, false), 10);
        assert_eq!(code(Some(&result(ShiftStatus::Completed, None)), true), 0);
    }
}
