//! The session's two ends of the continuity loop (01 section 8): at `session_start` the lead is
//! shown the newest transfer of the topic and the logbook, the status bar is told what the logbook
//! says and the index is brought up to date; at `session_end` a transfer is written when the
//! logbook changed, learnings are extracted and the index is brought up to date again.

use std::fmt::Display;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use busfactory_core::config::Config;
use busfactory_core::continuity::transfer::{self, Front, Transfer};
use busfactory_core::continuity::recall::MemoryIndex;
use busfactory_core::continuity::{learn, logbook, memory, Layout};
use busfactory_core::persist::fs::content_hash;
use busfactory_core::persist::index::Index;
use busfactory_core::persist::session::read_runs;
use busfactory_core::persist::time::date;
use busfactory_core::{Command, MemoryScope, ModelCompactor, Msg, ShiftStatus};

use crate::startup::Ctx;

/// How long the extraction call may take before the session ends without it.
const EXTRACT_WITHIN: Duration = Duration::from_secs(60);

/// What the session keeps of the continuity loop between its two ends.
pub struct Continuity {
    pub layout: Layout,
    /// The logbook's hash at `session_start`, to tell at the end whether it changed.
    logbook_at_start: Option<String>,
    /// Asks the lead's model, for the learnings.
    extractor: Option<Arc<ModelCompactor>>,
    /// The transfer written at `session_end`, for the `SessionEnd` event.
    pub ended: Option<PathBuf>,
}

fn warn(what: &str, why: impl Display) {
    eprintln!("busfactory: warning: {what}: {why}");
}

fn logbook_hash(layout: &Layout) -> Option<String> {
    fs::read(layout.logbook()).ok().map(|b| content_hash(&b))
}

/// The index is a cache, so a failure here is a warning.
pub fn reindex(layout: &Layout) {
    let synced = Index::open(&layout.index()).and_then(|mut i| i.sync(layout));
    if let Err(e) = synced {
        warn("indexing memory", e);
    }
}

impl Continuity {
    pub fn new(layout: Layout, extractor: Option<Arc<ModelCompactor>>) -> Self {
        let logbook_at_start = logbook_hash(&layout);
        Self {
            layout,
            logbook_at_start,
            extractor,
            ended: None,
        }
    }

    /// `session_start`: tells the graph about the logbook and the newest transfer, re-indexes, and
    /// returns what goes in front of the lead's task: the transfer of the topic (the `[transfer]`
    /// line and the whole file) and the logbook. Drivers are not shown either (Q24).
    pub fn start(
        &self,
        app: &mut busfactory_core::App<busfactory_graph::mini::MiniGraph>,
    ) -> Vec<String> {
        let l = &self.layout;
        let mut shown = Vec::new();
        if let Some(path) = transfer::latest(&l.transfers(), None) {
            let _ = app.step(Msg::TransferWritten { path });
        }
        if let Some(path) = transfer::latest(&l.transfers(), Some(&l.topic)) {
            match transfer::context(&path) {
                Ok(text) => shown.push(text),
                Err(e) => warn("reading the newest transfer", e),
            }
        }
        match logbook::read(l) {
            Ok(Some(logbook)) => {
                tell_status_bar(app, &logbook);
                shown.push(format!(
                    "[logbook] {}\n\n{}",
                    l.topic,
                    logbook.render().trim_end()
                ));
            }
            Ok(None) => {}
            Err(e) => warn("reading the logbook", e),
        }
        reindex(l);
        shown
    }
}

/// `model:logbook`, which the status bar shows: the goal and the first thing in progress.
pub fn tell_status_bar(
    app: &mut busfactory_core::App<busfactory_graph::mini::MiniGraph>,
    l: &logbook::Logbook,
) {
    for (section, text) in [
        ("goal", l.goal()),
        ("in_progress", l.in_progress().unwrap_or("")),
    ] {
        let _ = app.step(Msg::Command(Command::LogbookUpdate {
            section: section.into(),
            text: text.into(),
        }));
    }
}

/// `session_end`. Everything here is best effort: a failure is a warning and the session still
/// ends. The transfer's path is kept in `ctx.continuity` for the `SessionEnd` event.
pub fn end(ctx: &mut Ctx) {
    let Some(mut c) = ctx.continuity.take() else {
        return;
    };
    let cfg: Config = match ctx.loaded.as_ref() {
        Some(l) => l.config.clone(),
        None => return,
    };
    let Some(session) = ctx.session.as_ref() else {
        return;
    };
    let lead = ctx.finished.as_ref().map(|r| r.shift_id);
    let conv = lead.and_then(|run| {
        let file = session
            .dir
            .join("runs")
            .join(run.to_string())
            .join("conversation.jsonl");
        busfactory_core::run::transcript::load(&file)
            .ok()
            .map(|l| l.conv)
    });

    if cfg.continuity.transfer_on_end {
        let now_hash = logbook_hash(&c.layout);
        if now_hash.is_some() && now_hash != c.logbook_at_start {
            match write_transfer(ctx, &c.layout, conv.as_ref()) {
                Ok(path) => {
                    if let Some(app) = ctx.app.as_mut() {
                        let _ = app.stop(Msg::TransferWritten { path: path.clone() });
                    }
                    c.ended = Some(path);
                }
                Err(e) => warn("writing the transfer", e),
            }
        }
    }

    let completed = read_runs(&session.dir)
        .iter()
        .any(|r| r.status == ShiftStatus::Completed.as_value());
    let wanted = cfg.memory.extract_on_end && cfg.continuity.extract_learnings;
    if let (true, true, false, Some(conv), Some(rt), Some(extractor)) = (
        wanted,
        completed,
        ctx.interrupted,
        &conv,
        ctx.rt.as_ref(),
        &c.extractor,
    ) {
        let cancel = tokio_util::sync::CancellationToken::new();
        let asked = rt.block_on(async {
            tokio::time::timeout(EXTRACT_WITHIN, extractor.extract(conv, &cancel)).await
        });
        match asked {
            Ok(Ok(found)) if !found.is_empty() => {
                let now = SystemTime::now();
                let file =
                    memory::scope_dir(MemoryScope::User, "lead", &c.layout.project, &c.layout.data)
                        .join("LEARNINGS.md");
                let heading = format!("{} session {}", date(now), session.id);
                if let Err(e) = learn::append(&file, &found, &heading, &ctx.redactor) {
                    warn("writing LEARNINGS.md", e);
                }
            }
            Ok(Ok(_)) => {}
            Ok(Err(e)) => warn("extracting learnings", e),
            Err(_) => warn("extracting learnings", "timed out"),
        }
    }
    // H1.5: every finished driver run (role "driver", so never a lead shift) of the session whose
    // definition sets `memory` is asked for its learnings, and they go to that driver's own
    // `LEARNINGS.md` (the scope its `memory` names), never to the lead's. The same model that
    // extracts the lead's learnings is asked; at most four runs a session, since each is a call of
    // up to `EXTRACT_WITHIN`.
    if let (true, false, Some(drivers), Some(rt), Some(extractor)) = (
        wanted,
        ctx.interrupted,
        ctx.drivers.as_ref(),
        ctx.rt.as_ref(),
        &c.extractor,
    ) {
        let runs = read_runs(&session.dir)
            .into_iter()
            .filter(|r| r.role == "driver" && r.status == ShiftStatus::Completed.as_value());
        let mut asked = 0;
        for r in runs {
            let Some((def, dir)) = busfactory_core::DriverName::new(&r.driver)
                .ok()
                .and_then(|n| drivers.drivers.get(&n))
                .and_then(|d| {
                    Some((
                        d,
                        memory::memory_dir(d, &c.layout.project, Some(&c.layout.data))?,
                    ))
                })
            else {
                continue;
            };
            if asked == 4 {
                break;
            }
            let file = session
                .dir
                .join("runs")
                .join(&r.id)
                .join("conversation.jsonl");
            let Ok(loaded) = busfactory_core::run::transcript::load(&file) else {
                continue;
            };
            asked += 1;
            let cancel = tokio_util::sync::CancellationToken::new();
            let found = rt.block_on(async {
                tokio::time::timeout(EXTRACT_WITHIN, extractor.extract(&loaded.conv, &cancel)).await
            });
            match found {
                Ok(Ok(found)) if !found.is_empty() => {
                    if let Some(project) = memory::local_project(&dir) {
                        if let Err(e) = memory::ensure_local_ignored(project) {
                            warn("ignoring the local memory scope", e);
                            continue;
                        }
                    }
                    let heading =
                        format!("{} run {} ({})", date(SystemTime::now()), r.id, def.name);
                    if let Err(e) =
                        learn::append(&dir.join("LEARNINGS.md"), &found, &heading, &ctx.redactor)
                    {
                        warn("writing LEARNINGS.md", e);
                    }
                }
                Ok(Ok(_)) => {}
                Ok(Err(e)) => warn("extracting learnings", e),
                Err(_) => warn("extracting learnings", "timed out"),
            }
        }
    }
    reindex(&c.layout);
    ctx.continuity = Some(c);
}

/// The transfer for a session whose logbook changed: the logbook's goal and first open item, the
/// run's status and the session's outcome (`--outcome`, `BUSFACTORY_OUTCOME`).
fn write_transfer(
    ctx: &Ctx,
    layout: &Layout,
    conv: Option<&busfactory_core::Conversation>,
) -> Result<PathBuf, String> {
    let logbook = logbook::read(layout).map_err(|e| e.to_string())?;
    let mut body = serde_json::Value::Object(transfer::summarise(logbook.as_ref(), conv));
    ctx.redactor.redact_json(&mut body);
    let now = SystemTime::now();
    let status = ctx
        .finished
        .as_ref()
        .map_or("partial", |r| transfer::status_of(r.status));
    let front = Front {
        session: &layout.topic,
        date: &date(now),
        status,
        outcome: ctx.outcome.as_deref(),
    };
    let h = Transfer::build(&front, body.as_object().ok_or("no transfer body")?)?;
    transfer::write(layout, &h, false, now).map_err(|e| e.to_string())
}
