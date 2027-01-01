use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::paths::write_atomic;
use crate::switch;

pub const PIN: &str = "709816c7d34da9d44b962ac74896719bfb0a7aa1";

pub const PATCH: &str = include_str!("../patch/wave-factory-admit.patch");

pub const FEED_PATCH: &str = include_str!("../patch/wave-factory-queue-feed.patch");

const MARK: &str = ".rigyard-prepared";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub pin: String,
    pub patch_sha: String,
    #[serde(default)]
    pub feed_patch_sha: String,
    pub patched_sha: String,
    pub unpatched_sha: Option<String>,
    pub bin: PathBuf,
    pub unpatched: Option<PathBuf>,
}

fn record_file(state: &Path) -> PathBuf {
    state.join("install.json")
}

pub fn record(state: &Path) -> Option<Record> {
    serde_json::from_str(&fs::read_to_string(record_file(state)).ok()?).ok()
}

pub fn earlier_state(state: &Path) -> Option<String> {
    let earlier = state.join("wf");
    ["install.json", "owner.json", "switch.json", "cutover.json"]
        .iter()
        .any(|name| earlier.join(name).exists())
        .then(|| {
            format!(
                "{} holds the state of an earlier rigyard-wf, and this build keeps its state in {}: with no wave-factory running, move what is in {} up into {} (if a ledger.sqlite of the rigyard CLI is there already, keep one of the two) and run this again",
                earlier.display(),
                state.display(),
                earlier.display(),
                state.display()
            )
        })
}

pub fn admit_program(state: &Path) -> Result<PathBuf, String> {
    let installed = record(state)
        .ok_or("the patched wave-factory is not installed: run `rigyard-wf install` first")?;
    if sha256_file(&installed.bin)? != installed.patched_sha {
        return Err(format!(
            "{} is not the patched build that was installed (an older binary ignores the hook and runs natively without a word): run `rigyard-wf install` again",
            installed.bin.display()
        ));
    }
    let admit = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .with_file_name("rigyard-wf-admit");
    if !admit.is_file() {
        return Err(format!("{} is missing", admit.display()));
    }
    Ok(admit)
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(format!("{:x}", Sha256::digest(&bytes)))
}

fn run(command: &mut Command, what: &str) -> Result<String, String> {
    let out = command
        .output()
        .map_err(|e| format!("cannot start {what}: {e}"))?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = text.lines().rev().take(30).collect();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        return Err(format!("{what} failed: {}", tail.join("\n")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn git(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(dir);
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            command.env_remove(key);
        }
    }
    command
}

fn check_source(source: &Path) -> Result<(), String> {
    let shown = source.display();
    let top = run(
        git(source).args(["rev-parse", "--show-toplevel"]),
        "git rev-parse",
    )
    .map_err(|_| format!("refusing: {shown} is not a git checkout of Wave Factory"))?;
    let same = fs::canonicalize(&top).ok() == fs::canonicalize(source).ok();
    if !same {
        return Err(format!(
            "refusing: {shown} is inside the checkout {top}, not the top of one"
        ));
    }
    let head = run(git(source).args(["rev-parse", "HEAD"]), "git rev-parse")?;
    if head != PIN {
        return Err(format!(
            "refusing to build {head}: the patch is written for {PIN} only, and nothing else is built"
        ));
    }
    let changed = run(git(source).args(["status", "--porcelain"]), "git status")?;
    if !changed.is_empty() {
        return Err(format!(
            "refusing: the checkout {shown} is not clean ({} changed paths), and the pin has to be built as it is",
            changed.lines().count()
        ));
    }
    Ok(())
}

pub fn prepare(source: &Path, build: &Path) -> Result<(), String> {
    check_source(source)?;
    let patch_sha = format!("{:x}", Sha256::digest(PATCH.as_bytes()));
    let feed_patch_sha = format!("{:x}", Sha256::digest(FEED_PATCH.as_bytes()));
    let mark = format!("{PIN} {patch_sha} {feed_patch_sha}\n");
    if fs::read_to_string(build.join(MARK)).is_ok_and(|text| text == mark) {
        return Ok(());
    }
    if build.exists() {
        fs::remove_dir_all(build).map_err(|e| format!("cannot clear {}: {e}", build.display()))?;
    }
    fs::create_dir_all(build).map_err(|e| format!("cannot make {}: {e}", build.display()))?;
    let mut archive = git(source)
        .args(["archive", "HEAD"])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start git archive: {e}"))?;
    let unpacked = Command::new("tar")
        .arg("-x")
        .arg("-C")
        .arg(build)
        .stdin(archive.stdout.take().ok_or("git archive has no output")?)
        .output()
        .map_err(|e| format!("cannot start tar: {e}"))?;
    let archived = archive
        .wait()
        .map_err(|e| format!("cannot wait for git archive: {e}"))?;
    if !archived.success() || !unpacked.status.success() {
        return Err(format!(
            "cannot unpack the pin: {}",
            String::from_utf8_lossy(&unpacked.stderr)
        ));
    }
    for patch in [PATCH, FEED_PATCH] {
        let mut apply = Command::new("git")
            .current_dir(build)
            .args(["apply", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start git apply: {e}"))?;
        apply
            .stdin
            .take()
            .ok_or("git apply has no input")?
            .write_all(patch.as_bytes())
            .map_err(|e| format!("cannot give the patch to git apply: {e}"))?;
        let applied = apply
            .wait_with_output()
            .map_err(|e| format!("cannot wait for git apply: {e}"))?;
        if !applied.status.success() {
            return Err(format!(
                "a patch does not apply to {PIN}: {}",
                String::from_utf8_lossy(&applied.stderr)
            ));
        }
    }
    write_atomic(&build.join(MARK), mark.as_bytes())
}

fn cargo() -> Command {
    let mut command = match std::env::var("RIGYARD_WF_TOOLCHAIN") {
        Ok(toolchain) if !toolchain.is_empty() => {
            let mut command = Command::new("rustup");
            command.args(["run", &toolchain, "cargo"]);
            command
        }
        _ => Command::new("cargo"),
    };
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        let is_cargo = name.starts_with("CARGO") && name != "CARGO_HOME";
        if is_cargo || name.starts_with("RUSTUP_TOOLCHAIN") || name.starts_with("RUSTFLAGS") {
            command.env_remove(key);
        }
    }
    command.env_remove("RUSTC").env_remove("RUSTC_WRAPPER");
    command
}

pub fn install(
    source: &Path,
    bin: &Path,
    target_dir: &Path,
    state: &Path,
) -> Result<Record, String> {
    if !cfg!(target_os = "linux") {
        return Err("refusing: Wave Factory builds on Linux only".into());
    }
    check_source(source)?;
    if record(state).is_some() {
        return Err(format!(
            "the patched wave-factory is installed already ({}): run `rigyard-wf uninstall` first",
            record_file(state).display()
        ));
    }
    let kept = bin.with_extension("unpatched");
    if kept.exists() {
        return Err(format!(
            "refusing: {} is in the way, and it is the place where the unpatched binary is kept",
            kept.display()
        ));
    }
    let tree = target_dir.join("rigyard-tree");
    prepare(source, &tree)?;
    const OLDEST_RUSTC: (u32, u32) = (1, 94);
    let said = run(cargo().arg("--version"), "cargo --version")?;
    let version = said.split_whitespace().nth(1).unwrap_or("");
    let mut parts = version
        .split('.')
        .filter_map(|part| part.parse::<u32>().ok());
    let found = (parts.next(), parts.next());
    if let (Some(major), Some(minor)) = found {
        if (major, minor) < OLDEST_RUSTC {
            return Err(format!(
                "Wave Factory needs Rust {}.{} or newer and `{said}` is older: set RIGYARD_WF_TOOLCHAIN to a toolchain that is new enough",
                OLDEST_RUSTC.0, OLDEST_RUSTC.1
            ));
        }
    }
    run(
        cargo()
            .current_dir(&tree)
            .args([
                "build",
                "--release",
                "--locked",
                "-p",
                "wave-factory",
                "--target-dir",
            ])
            .arg(target_dir),
        "cargo build of the patched wave-factory",
    )?;
    let built = target_dir.join("release/wave-factory");
    if !built.is_file() {
        return Err(format!("the build left no {}", built.display()));
    }
    let parent = bin
        .parent()
        .ok_or_else(|| format!("{} has no folder", bin.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("cannot make {}: {e}", parent.display()))?;
    let had = bin.exists();
    let unpatched_sha = if had { Some(sha256_file(bin)?) } else { None };
    if had {
        fs::rename(bin, &kept).map_err(|e| format!("cannot keep {}: {e}", bin.display()))?;
    }
    let staged = bin.with_extension("rigyard-new");
    let placed = fs::copy(&built, &staged)
        .and_then(|_| fs::rename(&staged, bin))
        .map_err(|e| e.to_string());
    if let Err(why) = placed {
        let _ = fs::remove_file(&staged);
        if had {
            let _ = fs::rename(&kept, bin);
        }
        return Err(format!("cannot install {}: {why}", bin.display()));
    }
    let record = Record {
        pin: PIN.to_string(),
        patch_sha: format!("{:x}", Sha256::digest(PATCH.as_bytes())),
        feed_patch_sha: format!("{:x}", Sha256::digest(FEED_PATCH.as_bytes())),
        patched_sha: sha256_file(bin)?,
        unpatched_sha,
        bin: bin.to_path_buf(),
        unpatched: had.then_some(kept),
    };
    let text = serde_json::to_string_pretty(&record).map_err(|e| e.to_string())?;
    write_atomic(&record_file(state), text.as_bytes())?;
    Ok(record)
}

pub fn uninstall(state: &Path) -> Result<String, String> {
    let Some(record) = record(state) else {
        return Err(format!(
            "nothing is installed (there is no {})",
            record_file(state).display()
        ));
    };
    let on = switch::enabled(state);
    if !on.is_empty() {
        let roots: Vec<String> = on.iter().map(|e| e.root.display().to_string()).collect();
        return Err(format!(
            "these projects are still switched on: {}. Run `rigyard-wf disable` for them first",
            roots.join(", ")
        ));
    }
    if sha256_file(&record.bin)? != record.patched_sha {
        return Err(format!(
            "{} is not the file that was installed, so nothing was changed",
            record.bin.display()
        ));
    }
    let said = match (&record.unpatched, &record.unpatched_sha) {
        (Some(kept), Some(sha)) => {
            if sha256_file(kept)? != *sha {
                return Err(format!(
                    "{} is not the file that was kept, so nothing was changed",
                    kept.display()
                ));
            }
            fs::rename(kept, &record.bin)
                .map_err(|e| format!("cannot put {} back: {e}", kept.display()))?;
            format!(
                "put the unpatched wave-factory ({}) back at {}",
                &sha[..12],
                record.bin.display()
            )
        }
        _ => {
            fs::remove_file(&record.bin)
                .map_err(|e| format!("cannot remove {}: {e}", record.bin.display()))?;
            format!(
                "removed the patched wave-factory at {}: there was none before",
                record.bin.display()
            )
        }
    };
    fs::remove_file(record_file(state)).map_err(|e| format!("cannot remove the record: {e}"))?;
    Ok(said)
}
