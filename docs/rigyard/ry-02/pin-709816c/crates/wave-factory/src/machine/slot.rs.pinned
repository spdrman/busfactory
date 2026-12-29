//! `slot`: runs one compiler or test program when a slot is free. cargo calls it for each of them, so a command never waits
//! as a whole: Claude Code ends a command after ten minutes.

use super::child::{self, Ended};
use super::kept;
use super::memory;
use super::owner::Owner;
use super::queue::{Queue, Watch};
use super::runtime::{self, NO_QUEUE, RUN_LINK, RUSTC_LINK, note_later, note_once};
use super::settings::Settings;
use super::slice::{Ends, Slice};
use crate::desk;
use crate::fail::{OrBroken, Res};
use crate::locks::{Lock, Task};
use crate::out;
use crate::testlog::{self, DOCUMENTATION, Program};
use std::ffi::{OsStr, OsString};
use std::os::unix::process::{CommandExt, ExitStatusExt, parent_id};
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};

/// Set for everything that runs in a slot: a compiler that a test starts would else wait for the test to end.
const INSIDE: &str = "WAVE_FACTORY_SLOT";

/// How old the settings may be that a waiting one goes by.
const NEWS: Duration = Duration::from_secs(1);

/// The exit code when the program was called by one of the names that cargo gets, None when by its own.
pub fn called_as_link(words: &[OsString]) -> Option<Res<u8>> {
    let (name, words) = words.split_first()?;
    match Path::new(name).file_name()?.to_str()? {
        RUSTC_LINK => Some(compile(words)),
        RUN_LINK => Some(run(words)),
        _ => None,
    }
}

/// `wave-factory slot <program> <args...>`, for whatever is not started by cargo.
pub fn slot(words: &[OsString]) -> Res<u8> {
    if words.first().is_some_and(|program| is_compiler(program)) {
        compiler(words)
    } else {
        in_slot(words, stem(words), Some(tests(words)))
    }
}

fn compiler(words: &[OsString]) -> Res<u8> {
    if asks_only(words) {
        become_program(words)
    } else {
        in_slot(words, crate_of(words), None)
    }
}

/// cargo calls `<wrapper> <rustc> <args>`, and for clippy `<wrapper> <clippy-driver> <rustc> <args>`.
fn compile(words: &[OsString]) -> Res<u8> {
    let kept: Vec<OsString> = kept::wrapper()?.into_iter().collect();
    compiler(&[&kept, words].concat())
}

/// cargo calls `<runner> <program> <args>` for tests, benchmarks and doc tests, but for `cargo run` as well. That one may
/// be a server that runs for hours, so it takes no slot.
fn run(words: &[OsString]) -> Res<u8> {
    let started = words.first().map(Path::new).unwrap_or(Path::new(""));
    let is_cargo_run = is_built_to_run(started);
    let all = [kept::runner(started, is_cargo_run)?, words.to_vec()].concat();
    if is_cargo_run {
        become_program(&all)
    } else {
        in_slot(&all, test_of(words), Some(tests(words)))
    }
}

fn is_compiler(program: &OsStr) -> bool {
    let name = Path::new(program).file_name().unwrap_or_default();
    name == "rustc" || name == "clippy-driver"
}

/// Whether the call only asks rustc something, as cargo does before each build. The name `___` is cargo's own for that.
fn asks_only(words: &[OsString]) -> bool {
    let has = |list: &[&str]| words.iter().any(|word| list.iter().any(|w| word == w));
    let prints = |word: &OsString| word.to_string_lossy().starts_with("--print");
    has(&["-vV", "-V", "-Vv", "--version", "--help", "-h"])
        || (words.iter().any(prints) && crate_name(words).is_none_or(|name| name == "___"))
}

fn crate_name(words: &[OsString]) -> Option<String> {
    let at = words.iter().position(|word| word == "--crate-name");
    let name = at.and_then(|at| words.get(at + 1)).cloned();
    let glued = || {
        let mut words = words.iter().filter_map(|word| word.to_str());
        words
            .find_map(|word| word.strip_prefix("--crate-name="))
            .map(OsString::from)
    };
    Some(name.or_else(glued)?.to_string_lossy().into_owned())
}

/// The package that cargo builds or tests right now.
fn package() -> Option<String> {
    std::env::var("CARGO_PKG_NAME")
        .ok()
        .filter(|name| !name.is_empty())
}

fn crate_of(words: &[OsString]) -> String {
    match (package(), crate_name(words)) {
        (Some(package), Some(name)) if name == "build_script_build" => {
            format!("build script of {package}")
        }
        (Some(package), Some(name)) if name != package.replace('-', "_") => {
            format!("crate {name} of {package}")
        }
        (Some(name), _) | (None, Some(name)) => format!("crate {name}"),
        (None, None) => "a compiler".into(),
    }
}

fn test_of(words: &[OsString]) -> String {
    let name = target(words).unwrap_or_else(|| DOCUMENTATION.into());
    match package() {
        Some(package) if package.replace('-', "_") != name => format!("test {name} of {package}"),
        _ => format!("test {name}"),
    }
}

/// What the record of a test program says about the call.
fn tests(words: &[OsString]) -> Program {
    Program::new(package(), target(words), words.get(1..).unwrap_or_default())
}

/// The target's name. None for a doc test, which rustdoc calls `rust_out` whatever it tests.
fn target(words: &[OsString]) -> Option<String> {
    let stem = stem(words);
    let name = without_hash(&stem).unwrap_or(&stem);
    (name != kept::DOC_TEST).then(|| name.into())
}

fn stem(words: &[OsString]) -> String {
    let name = words.first().and_then(|word| Path::new(word).file_name());
    name.unwrap_or_default().to_string_lossy().into_owned()
}

/// The name of a test program without the hash that cargo puts behind it.
fn without_hash(name: &str) -> Option<&str> {
    let (name, hash) = name.rsplit_once('-')?;
    let is_hash = hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    is_hash.then_some(name)
}

/// Whether the program is one that `cargo run` starts: it lies where cargo puts finished programs, beside cargo's lock,
/// and has no hash in its name.
fn is_built_to_run(program: &Path) -> bool {
    let name = program.file_name().unwrap_or_default().to_string_lossy();
    let has_lock = |folder: &Path| folder.join(".cargo-lock").exists();
    let folder = program.parent();
    let above = folder
        .filter(|f| f.ends_with("examples"))
        .and_then(Path::parent);
    without_hash(&name).is_none() && [folder, above].into_iter().flatten().any(has_lock)
}

fn command(words: &[OsString]) -> Command {
    let (program, args) = words
        .split_first()
        .map_or((OsStr::new(""), &[][..]), |(p, a)| (p, a));
    let mut command = Command::new(program);
    command.args(args);
    command
}

/// Runs the program in place of this one; only an error comes back.
fn become_program(words: &[OsString]) -> Res<u8> {
    Err(command(words).exec()).or_broken(|| cannot_start(words))
}

fn cannot_start(words: &[OsString]) -> String {
    let program = words
        .first()
        .map(|p| p.to_string_lossy())
        .unwrap_or_default();
    format!("cannot start {program:?}")
}

/// `tests` is there when it is a test program, whose results are kept.
fn in_slot(words: &[OsString], what: String, tests: Option<Program>) -> Res<u8> {
    if std::env::var_os(INSIDE).is_some() {
        return become_program(words);
    }
    let note = if tests.is_some() {
        note_once
    } else {
        note_later
    };
    match wait(&what, note) {
        Ok(lock) => {
            runtime::forget(NO_QUEUE);
            run_in(words, &what, tests, lock)
        }
        // The queue is there to spare memory, not to stop work.
        Err(e) => {
            note(
                NO_QUEUE,
                &format!("compilers and tests do not wait for each other here: {e}"),
            );
            become_program(words)
        }
    }
}

fn wait(what: &str, note: fn(&str, &str)) -> Res<Lock> {
    let folder = runtime::folder()?;
    // What is wrong in the file `shell` has said.
    let settings = || Settings::in_force().settings;
    let owner = Owner::here();
    let task = Task {
        project: owner.as_ref().map(|o| o.name.clone()).unwrap_or_default(),
        root: owner.map(|o| o.root).unwrap_or_default(),
        what: what.into(),
    };
    let slice = Slice::shared().ok().filter(Slice::holds_me);
    let has_room = |reserve: u64| {
        let left = slice
            .as_ref()
            .and_then(|s| Some(s.limit()?.saturating_sub(s.used()?)));
        // What cannot be read does not count: without a slice only the computer's memory does.
        let least = [memory::available(), left].into_iter().flatten().min();
        least.is_none_or(|free| free >= reserve)
    };
    // The owner may change the settings while this one waits, and it holds up everybody behind it.
    let (mut now, mut read) = (settings(), Instant::now());
    let may_start = |held: usize| {
        if read.elapsed() > NEWS {
            (now, read) = (settings(), Instant::now());
        }
        held < now.slot_count() && has_room(now.reserve())
    };
    let _watch = watch_parent();
    let agent = desk::agent().unwrap_or_default();
    Queue::new(folder, note).take(&agent, &task, may_start)
}

/// The one place where a program in a slot is started and waited for.
fn run_in(words: &[OsString], what: &str, tests: Option<Program>, lock: Lock) -> Res<u8> {
    let slice = Slice::shared().ok().filter(Slice::holds_me);
    let ends = || slice.as_ref().and_then(Slice::ends);
    let before = ends();
    let mut program = command(words);
    program.env(INSIDE, "1");
    let mut log = tests.and_then(testlog::begin);
    let output = log.as_mut().and_then(|log| log.listen(&mut program));
    let Ended { status, lost } = child::run(program, output).or_broken(|| cannot_start(words))?;
    let after = ends();
    drop(lock);
    if let Some(log) = log {
        log.end(status);
    }
    if status.signal() == Some(libc::SIGKILL)
        && let Some(why) = before.zip(after).and_then(|(b, a)| why_killed(b, a))
    {
        out::note(format!("{what} was ended because {why}"));
    }
    if let Some(e) = lost {
        out::note(format!("cannot pass on the output of {what}: {e}"));
        // A green end would say that the caller has all of it.
        if status.success() {
            return Ok(1);
        }
    }
    end_like(status)
}

/// What the kernel's counters say about a program that was killed between the two; None when it was not the kernel.
fn why_killed(before: Ends, after: Ends) -> Option<&'static str> {
    if after.killed <= before.killed {
        None
    } else if after.at_limit > before.at_limit {
        Some(
            "all projects together reached the shared memory limit. The code is not the reason: run it again. \
             `wave-factory machine` shows what else is running",
        )
    } else {
        Some(
            "the whole computer ran out of memory, though the shared memory limit was not reached. The code is not the \
             reason: run it again. When it happens often, a lower limit or fewer slots leave more for everything else: \
             `wave-factory machine set`",
        )
    }
}

/// Ends as the program did, so that cargo and a shell see and say the same as without a slot.
fn end_like(status: ExitStatus) -> Res<u8> {
    if let Some(signal) = status.signal() {
        child::die_of(signal);
    }
    Ok(status.code().unwrap_or(1) as u8)
}

/// Ends this process when the one that started it is gone while it waits: a compiler would else run for nobody.
fn watch_parent() -> Watch {
    let parent = parent_id();
    Watch::start(move || {
        if parent_id() != parent {
            std::process::exit(128 + libc::SIGTERM);
        }
    })
}

#[cfg(test)]
mod tests;
