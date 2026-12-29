use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use busfactory_rigyard_admission::model::Status;
use busfactory_rigyard_admission::Ledger;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::admit::{ledger_file, now, patiently};
use crate::holders;
use crate::machine::{self, Machine};
use crate::owner::{self, Custody, Owner};
use crate::paths::write_atomic;
use crate::switch::{self, KEY};

const SETTINGS: &str = ".claude/settings.local.json";

pub struct Run<'a> {
    pub state: &'a Path,
    pub machine_toml: &'a Path,
    pub drain_wait: Duration,
    kill_at: Option<u32>,
    seen: u32,
}

impl<'a> Run<'a> {
    pub fn new(
        state: &'a Path,
        machine_toml: &'a Path,
        drain_wait: Duration,
        kill_at: Option<u32>,
    ) -> Run<'a> {
        Run {
            state,
            machine_toml,
            drain_wait,
            kill_at,
            seen: 0,
        }
    }

    fn mark(&mut self, label: &str) {
        self.seen += 1;
        if self.kill_at == Some(self.seen) {
            eprintln!("killed at {}: {label}", self.seen);
            std::process::abort();
        }
    }
}

pub enum Gate {
    Legacy,
    Native,
    Rigyard(u64),
    Wait(String),
    Heal,
    Lost(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Kept {
    root: PathBuf,
    existed: bool,
    made_dir: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Journal {
    id: String,
    to: Owner,
    base: u64,
    before: Option<Custody>,
    closed_before: bool,
    switch_existed: bool,
    saved_existed: bool,
    projects: Vec<Kept>,
}

fn journal_file(state: &Path) -> PathBuf {
    state.join("cutover.json")
}

fn images(state: &Path) -> PathBuf {
    state.join("cutover")
}

fn pending(state: &Path) -> Result<Option<Journal>, String> {
    let file = journal_file(state);
    match fs::read_to_string(&file) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| format!("{} cannot be read: {e}", file.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{} cannot be read: {e}", file.display())),
    }
}

fn try_lock(state: &Path) -> Result<Option<File>, String> {
    fs::create_dir_all(state).map_err(|e| format!("cannot make {}: {e}", state.display()))?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.join("cutover.lock"))
        .map_err(|e| e.to_string())?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e.to_string()),
    }
}

pub fn gate(state: &Path) -> Gate {
    if let Some(why) = crate::install::earlier_state(state) {
        return Gate::Lost(why);
    }
    match pending(state) {
        Err(why) => return Gate::Lost(why),
        Ok(Some(_)) => {
            return match try_lock(state) {
                Ok(Some(_)) => Gate::Heal,
                Ok(None) => Gate::Wait(
                    "a cutover of admission is in progress, this waits for it".to_string(),
                ),
                Err(why) => Gate::Lost(why),
            };
        }
        Ok(None) => {}
    }
    match owner::read(state) {
        Err(why) => Gate::Lost(why),
        Ok(None) => Gate::Legacy,
        Ok(Some(custody)) if custody.draining => Gate::Wait(format!(
            "a cutover to {} is draining the queue, this waits for it",
            custody.owner.other()
        )),
        Ok(Some(custody)) => match custody.owner {
            Owner::Native => Gate::Native,
            Owner::Rigyard => Gate::Rigyard(custody.generation),
        },
    }
}

pub fn describe(state: &Path) -> Option<String> {
    match pending(state) {
        Ok(None) => None,
        Err(why) => Some(why),
        Ok(Some(journal)) => Some(format!(
            "a cutover to {} did not finish ({}); the next job or `rigyard-wf cutover --recover` settles it, `--rollback` puts the previous owner back",
            journal.to,
            if matches!(try_lock(state), Ok(None)) {
                "it is still running"
            } else {
                "its process is gone"
            }
        )),
    }
}

fn open(state: &Path) -> Result<Ledger, String> {
    fs::create_dir_all(state).map_err(|e| format!("cannot make {}: {e}", state.display()))?;
    patiently(|| Ledger::open(&ledger_file(state))).map_err(|e| e.to_string())
}

fn early(why: String) -> (bool, String) {
    (false, why)
}

fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("cannot make {}: {e}", to.display()))?;
    for entry in fs::read_dir(from).map_err(|e| format!("cannot read {}: {e}", from.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let target = to.join(entry.file_name());
        if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            let bytes = fs::read(entry.path())
                .map_err(|e| format!("cannot read {}: {e}", entry.path().display()))?;
            write_atomic(&target, &bytes)?;
        }
    }
    Ok(())
}

fn read_if_there(file: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(file) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", file.display())),
    }
}

pub fn cutover(run: &mut Run, to: Owner, admit: &Path) -> Result<String, String> {
    run.mark("start");
    let state = run.state;
    let Some(_lock) = try_lock(state)? else {
        return Err("another cutover is running on this computer".into());
    };
    if pending(state)?.is_some() {
        return Err("an earlier cutover did not finish: run `rigyard-wf cutover --recover` or `--rollback` first".into());
    }
    let before = owner::read(state)?;
    if before.is_some_and(|custody| custody.owner == to && !custody.draining) {
        return Err(format!("{to} already owns admission on this computer"));
    }
    let mut ledger = open(state)?;
    let base = ledger.current_generation().map_err(|e| e.to_string())?;
    let closed_before = ledger.is_closed().map_err(|e| e.to_string())?;
    let roots: Vec<PathBuf> = match to {
        Owner::Rigyard => Machine::load(run.machine_toml, machine::total_memory())?
            .projects
            .into_iter()
            .map(|project| project.path.canonicalize().unwrap_or(project.path))
            .collect(),
        Owner::Native => switch::enabled(state)
            .into_iter()
            .map(|entry| entry.root)
            .collect(),
    };
    let dir = images(state);
    let _ = fs::remove_dir_all(&dir);
    let mut projects = Vec::new();
    for (i, root) in roots.iter().enumerate() {
        let existed = match read_if_there(&root.join(SETTINGS))? {
            Some(bytes) => {
                write_atomic(&dir.join(format!("settings-{i}")), &bytes)?;
                true
            }
            None => false,
        };
        projects.push(Kept {
            root: root.clone(),
            existed,
            made_dir: !existed && !root.join(".claude").exists(),
        });
    }
    let switch_existed = match read_if_there(&switch::list_file(state))? {
        Some(bytes) => {
            write_atomic(&dir.join("switch.json"), &bytes)?;
            true
        }
        None => false,
    };
    let saved_existed = state.join("saved").is_dir();
    if saved_existed {
        copy_tree(&state.join("saved"), &dir.join("saved"))?;
    }
    let journal = Journal {
        id: Uuid::now_v7().simple().to_string(),
        to,
        base,
        before,
        closed_before,
        switch_existed,
        saved_existed,
        projects,
    };
    let text = serde_json::to_string_pretty(&journal).map_err(|e| e.to_string())?;
    write_atomic(&journal_file(state), text.as_bytes())?;
    run.mark("journal written");
    let outcome = (|| -> Result<String, (bool, String)> {
        ledger
            .set_closed(true, now())
            .map_err(|e| early(e.to_string()))?;
        run.mark("ledger closed to new starts");
        owner::write(
            state,
            &Custody {
                owner: to.other(),
                generation: journal.base,
                draining: true,
            },
        )
        .map_err(early)?;
        run.mark("owner marked draining");
        let end = Instant::now() + run.drain_wait;
        loop {
            holders::sweep(state, &mut ledger, "");
            let tick = now();
            let running: Vec<String> = holders::list(state)
                .into_iter()
                .filter(|holder| {
                    holder.is_alive()
                        && matches!(
                            ledger.status(holder.job, holder.attempt, tick),
                            Ok(Status::Admitted(_))
                        )
                })
                .map(|holder| format!("{} for {}", holder.what, holder.project))
                .collect();
            let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty());
            let native = match (to, runtime) {
                (Owner::Rigyard, Some(dir)) => {
                    fs::read_dir(PathBuf::from(dir).join("wave-factory")).map_or(0, |entries| {
                        entries
                            .filter_map(Result::ok)
                            .filter(|entry| {
                                entry.file_name().to_string_lossy().starts_with("slot-")
                            })
                            .filter(|entry| {
                                File::open(entry.path()).is_ok_and(|slot| {
                                    matches!(slot.try_lock(), Err(TryLockError::WouldBlock))
                                })
                            })
                            .count()
                    })
                }
                _ => 0,
            };
            if running.is_empty() && native == 0 {
                break;
            }
            if Instant::now() >= end {
                return Err(early(format!(
                "drain: after {} s, {} still hold a Rigyard slot ({}) and {} still hold a native slot",
                run.drain_wait.as_secs(),
                running.len(),
                running.join(", "),
                native
            )));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        run.mark("drained");
        match to {
            Owner::Rigyard => {
                for kept in &journal.projects {
                    if switch::is_on(state, &kept.root.to_string_lossy()) {
                        continue;
                    }
                    switch::enable(state, run.machine_toml, &kept.root, admit).map_err(early)?;
                    run.mark(&format!("settings switched on for {}", kept.root.display()));
                }
            }
            Owner::Native => {
                let tick = now();
                for holder in holders::list(state) {
                    if matches!(
                        ledger.status(holder.job, holder.attempt, tick),
                        Ok(Status::Queued(_) | Status::Ready)
                    ) {
                        let _ = ledger.cancel(holder.job, holder.attempt, tick);
                    }
                }
                run.mark("queued tickets cancelled");
            }
        }
        let generation = ledger
            .claim_generation(now())
            .map_err(|e| early(e.to_string()))?;
        let tick = now();
        for held in ledger.active().map_err(|e| early(e.to_string()))? {
            let _ = ledger.release(&held.reservation_id, tick);
        }
        run.mark("generation claimed, stale reservations released");
        owner::write(
            state,
            &Custody {
                owner: to,
                generation,
                draining: false,
            },
        )
        .map_err(early)?;
        run.mark("owner switched");
        finish(run, &mut ledger, &journal).map_err(|why| (true, why))?;
        Ok(format!(
        "admission on this computer is now owned by {to}: generation {} to {generation}, {} project(s) {}",
        journal.base,
        journal.projects.len(),
        if to == Owner::Rigyard {
            "switched on"
        } else {
            "switched off"
        }
    ))
    })();
    match outcome {
        Ok(report) => Ok(report),
        Err((false, why)) => match restore(run, &mut ledger, &journal) {
            Ok(done) => Err(format!("{why}; rolled back: {done}")),
            Err(also) => Err(format!(
                "{why}; the rollback did not finish either: {also}. `rigyard-wf cutover --rollback` tries again"
            )),
        },
        Err((true, why)) => Err(format!(
            "{why}. The owner is already switched; `rigyard-wf cutover --recover` finishes it"
        )),
    }
}

fn finish(run: &mut Run, ledger: &mut Ledger, journal: &Journal) -> Result<(), String> {
    let state = run.state;
    ledger
        .set_closed(journal.to == Owner::Native, now())
        .map_err(|e| e.to_string())?;
    run.mark("ledger opened or closed for the new owner");
    if journal.to == Owner::Native {
        for entry in switch::enabled(state) {
            match switch::disable(state, run.machine_toml, &entry.root) {
                Ok(_) => {}
                Err(why) if why.contains("is not switched on") => {}
                Err(why) => return Err(why),
            }
            run.mark(&format!(
                "settings switched off for {}",
                entry.root.display()
            ));
        }
    }
    let _ = fs::remove_file(journal_file(state));
    let _ = fs::remove_dir_all(images(state));
    Ok(())
}

fn restore(run: &mut Run, ledger: &mut Ledger, journal: &Journal) -> Result<String, String> {
    let state = run.state;
    ledger.set_closed(true, now()).map_err(|e| e.to_string())?;
    run.mark("rollback: ledger closed");
    let flipped = owner::read(state)?.is_some_and(|custody| {
        custody.owner == journal.to && !custody.draining && custody.generation > journal.base
    });
    let dir = images(state);
    let by_hand = |file: &Path| {
        format!(
            "{} was changed by hand during the cutover, so it is not touched: put it right by hand, then run the rollback again",
            file.display()
        )
    };
    let originals: Vec<Vec<u8>> = fs::read_dir(dir.join("saved"))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter_map(|entry| fs::read(entry.path().join("settings.local.json")).ok())
                .collect()
        })
        .unwrap_or_default();
    for (i, kept) in journal.projects.iter().enumerate() {
        let settings = kept.root.join(SETTINGS);
        let now_bytes = read_if_there(&settings)?;
        let ours = now_bytes.as_ref().is_none_or(|bytes| {
            String::from_utf8_lossy(bytes).contains(KEY) || originals.contains(bytes)
        });
        if kept.existed {
            let copy = fs::read(dir.join(format!("settings-{i}")))
                .map_err(|e| format!("the copy of {} is gone: {e}", settings.display()))?;
            if now_bytes.as_ref() != Some(&copy) {
                if !ours {
                    return Err(by_hand(&settings));
                }
                write_atomic(&settings, &copy)?;
            }
        } else {
            if !ours {
                return Err(by_hand(&settings));
            }
            if now_bytes.is_some() {
                fs::remove_file(&settings).map_err(|e| e.to_string())?;
            }
            if kept.made_dir {
                let _ = fs::remove_dir(kept.root.join(".claude"));
            }
        }
        run.mark(&format!("rollback: {} put back", settings.display()));
    }
    let list = switch::list_file(state);
    if journal.switch_existed {
        let copy = fs::read(dir.join("switch.json")).map_err(|e| e.to_string())?;
        if read_if_there(&list)?.as_ref() != Some(&copy) {
            write_atomic(&list, &copy)?;
        }
    } else if let Err(e) = fs::remove_file(&list) {
        if e.kind() != ErrorKind::NotFound {
            return Err(e.to_string());
        }
    }
    let saved = state.join("saved");
    let _ = fs::remove_dir_all(&saved);
    if journal.saved_existed {
        copy_tree(&dir.join("saved"), &saved)?;
    }
    run.mark("rollback: switch list and saved copies put back");
    if flipped {
        ledger.claim_generation(now()).map_err(|e| e.to_string())?;
        let tick = now();
        for holder in holders::list(state) {
            if matches!(
                ledger.status(holder.job, holder.attempt, tick),
                Ok(Status::Queued(_) | Status::Ready)
            ) {
                let _ = ledger.cancel(holder.job, holder.attempt, tick);
            }
        }
        for held in ledger.active().map_err(|e| e.to_string())? {
            let _ = ledger.release(&held.reservation_id, tick);
        }
        run.mark("rollback: the new owner is fenced");
    }
    match journal.before {
        Some(custody) => owner::write(
            state,
            &Custody {
                owner: custody.owner,
                generation: ledger.current_generation().map_err(|e| e.to_string())?,
                draining: false,
            },
        )?,
        None => match fs::remove_file(owner::file(state)) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        },
    }
    run.mark("rollback: owner put back");
    ledger
        .set_closed(journal.closed_before, now())
        .map_err(|e| e.to_string())?;
    run.mark("rollback: ledger put back");
    let _ = fs::remove_file(journal_file(state));
    let _ = fs::remove_dir_all(&dir);
    Ok(format!(
        "admission is back with {} (generation {})",
        journal
            .before
            .map_or("the per-project switch".to_string(), |c| c
                .owner
                .to_string()),
        ledger.current_generation().map_err(|e| e.to_string())?
    ))
}

fn settle(run: &mut Run, back: bool) -> Result<String, String> {
    let state = run.state;
    let Some(_lock) = try_lock(state)? else {
        return Err("a cutover is running on this computer".into());
    };
    let Some(journal) = pending(state)? else {
        let _ = fs::remove_dir_all(images(state));
        return Ok("no cutover was left unfinished".into());
    };
    let mut ledger = open(state)?;
    let flipped = owner::read(state)?.is_some_and(|custody| {
        custody.owner == journal.to && !custody.draining && custody.generation > journal.base
    });
    if flipped && !back {
        finish(run, &mut ledger, &journal)?;
        Ok(format!("finished the cutover to {}", journal.to))
    } else {
        restore(run, &mut ledger, &journal)
    }
}

pub fn recover(run: &mut Run) -> Result<String, String> {
    settle(run, false)
}

pub fn rollback(run: &mut Run) -> Result<String, String> {
    settle(run, true)
}
