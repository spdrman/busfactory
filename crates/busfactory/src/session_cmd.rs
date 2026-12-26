//! The `session` subcommands (06 section 1): they read what `busfactory run` left in the state
//! directory, and the index that summarises it.

use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use busfactory_core::config;
use busfactory_core::persist::index::Index;
use busfactory_core::persist::paths::{project_dir, Paths};
use busfactory_core::persist::retention::{parse_age, prune, worktrees};
use busfactory_core::persist::session::{read_snapshot, SessionMeta};
use busfactory_core::persist::session_read::{self, markdown};
use busfactory_core::state::value::{get, value_to_json};
use busfactory_core::state::{LOGBOOK, TRANSFER_LATEST};
use busfactory_core::{BusfactoryError, Redactor, SessionId, ShiftId};
use serde_json::{json, Value as Json};

use crate::cli::{Global, RunArgs, SessionCmd};

/// `session resume <id> --run <run> "<message>"` as the arguments of a headless run that
/// continues that shift in that session (01 section 5.4).
pub fn resume_args(
    g: &Global,
    id: &str,
    run: &str,
    message: Option<String>,
) -> Result<RunArgs, BusfactoryError> {
    id.parse::<SessionId>()
        .map_err(|_| BusfactoryError::Usage(format!("session {id}: not a session id")))?;
    let dir = g.paths()?.state.join("sessions").join(id);
    if !dir.join("session.json").is_file() {
        return Err(BusfactoryError::Usage(format!("no session {id}")));
    }
    let shift: ShiftId = run
        .parse()
        .map_err(|_| BusfactoryError::Usage(format!("run {run}: not a shift id")))?;
    if !dir
        .join("runs")
        .join(run)
        .join("conversation.jsonl")
        .is_file()
    {
        return Err(BusfactoryError::Usage(format!(
            "session {id} has no saved conversation for run {run}"
        )));
    }
    let message = message.filter(|m| !m.trim().is_empty()).ok_or_else(|| {
        BusfactoryError::Usage("session resume --run <run> needs a message".into())
    })?;
    Ok(RunArgs {
        prompt: Some(message),
        session_dir: Some(dir),
        resume: Some(shift),
        ..RunArgs::default()
    })
}

pub fn session(cmd: &SessionCmd, g: &Global, redactor: &Redactor) -> Result<u8, BusfactoryError> {
    let paths = g.paths()?;
    let mut out = std::io::stdout().lock();
    // Only a well-formed id gets to name a path.
    let dir_of = |id: &str| -> Result<PathBuf, BusfactoryError> {
        id.parse::<SessionId>()
            .map_err(|_| BusfactoryError::Usage(format!("session {id}: not a session id")))?;
        let dir = paths.state.join("sessions").join(id);
        if dir.join("session.json").is_file() {
            Ok(dir)
        } else {
            Err(BusfactoryError::Usage(format!("no session {id}")))
        }
    };
    match cmd {
        SessionCmd::List { rebuild, names } => {
            let mut rows = index(&paths, *rebuild)?.list()?;
            if *names {
                for r in &rows {
                    writeln!(out, "{}", r["id"].as_str().unwrap_or_default())?;
                }
            } else if g.json {
                let mut all = Json::Array(rows);
                redactor.redact_json(&mut all);
                writeln!(out, "{all}")?;
            } else {
                for r in &mut rows {
                    redactor.redact_json(r);
                    let col = |k: &str| r[k].as_str().unwrap_or("-").to_owned();
                    writeln!(
                        out,
                        "{}  {}  {:>3} shifts  {:<10}  ${:.4}  {}",
                        col("id"),
                        col("started_at"),
                        r["runs"],
                        col("outcome"),
                        r["cost_usd"].as_f64().unwrap_or(0.0),
                        col("topic")
                    )?;
                }
            }
        }
        SessionCmd::Show { id } => {
            let dir = dir_of(id)?;
            let mut shown = index(&paths, false)?
                .show(id)?
                .ok_or_else(|| BusfactoryError::Usage(format!("no session {id}")))?;
            // `session` is session.json as it is on disk, which has `started`, `lead` and `cwd`.
            shown["session"] =
                serde_json::to_value(SessionMeta::read(&dir)?).map_err(std::io::Error::other)?;
            // The latest transfer and the logbook are what the graph held at the last snapshot.
            let snap = read_snapshot(&dir).ok();
            let input = |k: &str| snap.as_ref().and_then(|s| s.inputs.get(k));
            shown["transfer"] = input(TRANSFER_LATEST)
                .and_then(|h| get(h, "path"))
                .map_or(Json::Null, value_to_json);
            shown["logbook"] = input(LOGBOOK).map_or(Json::Null, value_to_json);
            redactor.redact_json(&mut shown);
            if g.json {
                writeln!(out, "{shown}")?;
            } else {
                writeln!(
                    out,
                    "{}",
                    serde_json::to_string_pretty(&shown).map_err(std::io::Error::other)?
                )?;
                for w in worktrees(&paths, id) {
                    writeln!(out, "worktree kept: {}", w.display())?;
                }
            }
        }
        SessionCmd::Log { id } => {
            for row in session_read::commit_rows(&dir_of(id)?)? {
                writeln!(out, "{row}")?;
            }
        }
        SessionCmd::Replay { id, .. } => {
            let hash = session_read::messages_hash(&dir_of(id)?)?;
            if g.json {
                writeln!(out, "{}", json!({ "hash": hash }))?;
            } else {
                writeln!(out, "{hash}")?;
            }
        }
        SessionCmd::Export { id, format } => {
            let dir = dir_of(id)?;
            let md = format.as_deref() != Some("jsonl");
            for run in busfactory_core::persist::session::read_runs(&dir) {
                let lines = session_read::run_transcript(&dir, &run.id, redactor)?;
                if md {
                    let file = dir.join("export").join(format!("{}.md", run.id));
                    busfactory_core::persist::fs::create_private_dir(&dir.join("export"))?;
                    busfactory_core::persist::fs::write_atomic(
                        &file,
                        markdown(&run.id, &run.driver, &lines),
                    )?;
                    writeln!(out, "{}", file.display())?;
                } else {
                    for v in lines {
                        writeln!(out, "{v}")?;
                    }
                }
            }
        }
        SessionCmd::Prune { older_than } => {
            let age = match older_than {
                Some(a) => parse_age(a).map_err(BusfactoryError::Usage)?,
                None => {
                    let project = project_dir(&g.project_dir()?).join("settings.toml");
                    let cfg = config::load(&paths.config_file(), Some(&project))?.config;
                    Duration::from_secs(u64::from(cfg.persist.session_retention_days) * 86_400)
                }
            };
            let removed = prune(&paths, SystemTime::now(), age)?;
            if g.json {
                writeln!(out, "{}", json!({ "removed": removed }))?;
            } else {
                for id in &removed {
                    writeln!(out, "removed {id}")?;
                }
                writeln!(out, "{} sessions removed", removed.len())?;
            }
        }
        SessionCmd::Resume {
            id, run, message, ..
        } => {
            let dir = dir_of(id)?;
            let resumed = session_read::resumed(&dir, id)?;
            if g.json {
                writeln!(out, "{resumed}")?;
            } else {
                writeln!(
                    out,
                    "resumed {id}: {} runs, snapshot at {}, {} commits replayed",
                    resumed["runs"], resumed["snapshot_time"], resumed["replayed"]
                )?;
            }
            if run.is_some() || message.is_some() {
                eprintln!("busfactory: session resume: continuing a shift needs the interactive loop: not yet");
                return Ok(2);
            }
        }
    }
    Ok(0)
}

/// The index, opened now and not before. A missing file, or one that disagrees with the
/// directories on how many sessions there are, is rebuilt (07 section 2.3).
pub(crate) fn index(paths: &Paths, rebuild: bool) -> Result<Index, BusfactoryError> {
    let sessions = paths.state.join("sessions");
    let path = paths.data.join("index.sqlite");
    let fresh = !path.is_file();
    let mut idx = Index::open(&path)?;
    if (rebuild || fresh || !idx.matches(&sessions)?) && sessions.is_dir() {
        idx.rebuild(&sessions)?;
    }
    Ok(idx)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use busfactory_core::persist::index::Index;
    use busfactory_core::persist::session::SessionMeta;
    use busfactory_core::state::SCHEMA;
    use busfactory_core::SessionId;
    use serde_json::json;

    #[test]
    fn a_session_the_index_refuses_does_not_make_every_call_rebuild_it() {
        let home = busfactory_testkit::xdg_temp();
        let sessions = home.paths.state.join("sessions");
        let mut fresh = None;
        for (name, version) in [("fresh", SCHEMA), ("older", SCHEMA - 1)] {
            let dir = sessions.join(name);
            fs::create_dir_all(&dir).unwrap();
            let mut meta = SessionMeta::new(
                SessionId::new(),
                "2026-12-01T00:00:00.000Z".into(),
                Some("original".into()),
                "/p".into(),
                "lead",
            );
            meta.schema_version = version;
            meta.write(&dir).unwrap();
            if name == "fresh" {
                fresh = Some(meta);
            }
        }
        let mut fresh = fresh.unwrap();
        drop(super::index(&home.paths, false).unwrap());

        fresh.topic = Some("changed in the index only".into());
        Index::open(&home.paths.data.join("index.sqlite"))
            .unwrap()
            .upsert(&fresh, &[])
            .unwrap();

        let rows = super::index(&home.paths, false).unwrap().list().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["topic"], "changed in the index only");
    }

    #[test]
    fn a_damaged_index_file_is_rebuilt_and_the_session_list_still_answers() {
        let home = busfactory_testkit::xdg_temp();
        let dir = home.paths.state.join("sessions/fresh");
        fs::create_dir_all(&dir).unwrap();
        SessionMeta::new(
            SessionId::new(),
            "2026-12-01T00:00:00.000Z".into(),
            Some("original".into()),
            "/p".into(),
            "lead",
        )
        .write(&dir)
        .unwrap();
        fs::create_dir_all(&home.paths.data).unwrap();
        fs::write(home.paths.data.join("index.sqlite"), "garbage ".repeat(500)).unwrap();
        for rebuild in [false, true] {
            let rows = super::index(&home.paths, rebuild).unwrap().list().unwrap();
            assert_eq!(rows.len(), 1, "rebuild {rebuild}");
            assert_eq!(rows[0]["topic"], "original");
        }
    }

    #[test]
    fn an_export_says_which_lines_a_client_sent() {
        let lines = [
            json!({"t": "t1", "type": "message", "role": "user", "via": "mcp", "client": "editor", "blocks": [{"type": "text", "text": "from the client"}]}),
            json!({"t": "t2", "type": "message", "role": "user", "blocks": [{"type": "text", "text": "typed"}]}),
        ];
        let md = super::markdown("R1", "lead", &lines);
        assert!(
            md.contains("## user, via mcp (editor) (t1)\n\nfrom the client"),
            "{md}"
        );
        assert!(md.contains("## user (t2)\n\ntyped"), "{md}");
    }
}
