//! Exporting a route's native subagents as Claude Code agent files (#283, spec section 4.2).
//!
//! The compiled invocation hands native subagents to the CLI inline (`--agents <json>`), which
//! writes nothing. This export is for a person who wants the files anyway: `preview` shows the
//! exact diff against what is on disk, and `apply` writes only with the hash of the diff that was
//! shown, so nothing is overwritten that the person did not see.

use std::path::{Path, PathBuf};

use indexmap::IndexMap;

use super::compile::{content_hash, native_drivers};
use super::Route;
use crate::driver::DriverDef;
use crate::ids::DriverName;
use crate::persist::fs::write_atomic;

/// One file the export would write: its name in the directory, what is there now and what would
/// be.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ExportFile {
    pub name: String,
    pub old: Option<String>,
    pub new: String,
}

/// A previewed export: the directory, the files, the diff a person reads and its hash, which is
/// the consent `apply` takes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Export {
    pub dir: PathBuf,
    pub files: Vec<ExportFile>,
    pub diff: String,
    pub hash: String,
}

/// What is at `path` now: `None` when nothing is, the text of a plain file, and an error for
/// anything else (a symlink, a directory, a file that is not UTF-8), which is never written to.
fn current(path: &Path) -> Result<Option<String>, String> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
        Ok(md) if md.file_type().is_symlink() || !md.is_file() => Err(format!(
            "{} is not a plain file, refusing to write through it",
            path.display()
        )),
        Ok(_) => std::fs::read_to_string(path)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display())),
    }
}

/// A Claude Code agent file: YAML frontmatter (the description as a JSON string, which YAML
/// reads as the same string) and the prompt.
fn driver_file(name: &str, driver: &serde_json::Value) -> String {
    let tools: Vec<&str> = driver["tools"]
        .as_array()
        .map(|t| t.iter().filter_map(serde_json::Value::as_str).collect())
        .unwrap_or_default();
    let mut out = format!(
        "---\nname: {name}\ndescription: {}\n",
        driver["description"]
    );
    if !tools.is_empty() {
        out.push_str(&format!("tools: {}\n", tools.join(", ")));
    }
    if let Some(m) = driver["model"].as_str() {
        out.push_str(&format!("model: {m}\n"));
    }
    out.push_str("---\n\n");
    out.push_str(driver["prompt"].as_str().unwrap_or_default());
    out.push('\n');
    out
}

/// What exporting `wf`'s native subagents into `dir` would change. Files that would not change
/// are left out; nothing is written.
pub fn preview(
    wf: &Route,
    drivers: &IndexMap<DriverName, DriverDef>,
    dir: &Path,
) -> Result<Export, String> {
    /// `dir` made absolute with every symlink in it resolved. A symlink may lead deeper (`/tmp`
    /// to `/private/tmp`) but not sideways or up, so a repository that ships `.claude -> ~/.claude`
    /// cannot send the files out of the project; a symlink as the directory itself is refused too.
    fn resolve(dir: &Path) -> Result<PathBuf, String> {
        let dir = std::path::absolute(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        if std::fs::symlink_metadata(&dir).is_ok_and(|md| md.file_type().is_symlink()) {
            return Err(format!(
                "{} is a symlink, refusing to write through it",
                dir.display()
            ));
        }
        let mut below = PathBuf::new();
        let mut here = dir.as_path();
        // The nearest ancestor that exists, and the names under it that do not yet.
        while std::fs::symlink_metadata(here).is_err() {
            let (Some(up), Some(name)) = (here.parent(), here.file_name()) else {
                break;
            };
            below = Path::new(name).join(&below);
            here = up;
        }
        for p in here.ancestors() {
            if std::fs::symlink_metadata(p).is_ok_and(|md| md.file_type().is_symlink()) {
                let says = |e: std::io::Error| format!("{}: {e}", p.display());
                let to = p.canonicalize().map_err(says)?;
                let from = p.parent().unwrap_or(p).canonicalize().map_err(says)?;
                if !to.starts_with(&from) {
                    return Err(format!(
                        "{} is a symlink to {}, outside its own directory; refusing to write through it",
                        p.display(),
                        to.display()
                    ));
                }
            }
        }
        let here = here
            .canonicalize()
            .map_err(|e| format!("{}: {e}", here.display()))?;
        Ok(here.join(below))
    }

    /// A line diff of `old` and `new`: ` ` for a line both have, `-` and `+` for the rest. A pair too
    /// big to compare line by line is shown as all of one and all of the other. Lines split on `\n`
    /// only, so a file that differs in its line ends (`\r`) shows a changed line.
    fn line_diff(old: &str, new: &str) -> String {
        let (a, b): (Vec<&str>, Vec<&str>) = (
            old.strip_suffix('\n').unwrap_or(old).split('\n').collect(),
            new.strip_suffix('\n').unwrap_or(new).split('\n').collect(),
        );
        let mut out = String::new();
        if a.len().saturating_mul(b.len()) > 4_000_000 {
            a.iter().for_each(|l| out.push_str(&format!("-{l}\n")));
            b.iter().for_each(|l| out.push_str(&format!("+{l}\n")));
            return out;
        }
        // lcs[i][j]: the longest common run of a[i..] and b[j..].
        let mut lcs = vec![vec![0u32; b.len() + 1]; a.len() + 1];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                lcs[i][j] = if a[i] == b[j] {
                    lcs[i + 1][j + 1] + 1
                } else {
                    lcs[i + 1][j].max(lcs[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                out.push_str(&format!(" {}\n", a[i]));
                i += 1;
                j += 1;
            } else if j < b.len() && (i == a.len() || lcs[i][j + 1] >= lcs[i + 1][j]) {
                out.push_str(&format!("+{}\n", b[j]));
                j += 1;
            } else {
                out.push_str(&format!("-{}\n", a[i]));
                i += 1;
            }
        }
        out
    }
    let dir = &resolve(dir)?;
    let mut files = Vec::new();
    let mut diff = String::new();
    for parent in 0..wf.stops.len() {
        for (name, driver) in native_drivers(wf, drivers, parent) {
            let file = format!("{name}.md");
            let new = driver_file(&name, &driver);
            let old = current(&dir.join(&file))?;
            if old.as_deref() == Some(new.as_str()) {
                continue;
            }
            let from = if old.is_some() {
                file.as_str()
            } else {
                "/dev/null"
            };
            diff.push_str(&format!("--- {from}\n+++ {file}\n"));
            diff.push_str(&line_diff(old.as_deref().unwrap_or_default(), &new));
            files.push(ExportFile {
                name: file,
                old,
                new,
            });
        }
    }
    let hash = content_hash(&format!("{}\n{diff}", dir.display()));
    Ok(Export {
        dir: dir.to_path_buf(),
        files,
        diff,
        hash,
    })
}

/// Writes the previewed files, if `consent` is the hash of the diff the person saw and the disk
/// still matches it.
pub fn apply(export: &Export, consent: &str) -> Result<Vec<PathBuf>, String> {
    if consent != export.hash {
        return Err(format!(
            "{consent} is not the hash of this export's diff; preview it again and pass the hash it prints"
        ));
    }
    for f in &export.files {
        if current(&export.dir.join(&f.name))? != f.old {
            return Err(format!(
                "{} changed since the preview; preview again, nothing was written",
                f.name
            ));
        }
    }
    if !export.files.is_empty() {
        std::fs::create_dir_all(&export.dir)
            .map_err(|e| format!("{}: {e}", export.dir.display()))?;
    }
    let mut written = Vec::new();
    for f in &export.files {
        let path = export.dir.join(&f.name);
        write_atomic(&path, &f.new).map_err(|e| format!("{}: {e}", path.display()))?;
        written.push(path);
    }
    Ok(written)
}
