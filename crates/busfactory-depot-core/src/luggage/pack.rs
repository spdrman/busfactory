//! Building a luggage from the worktree the client is in.
//!
//! Git decides what the tree is: tracked files as they are on disk now, plus untracked files that
//! are not ignored. `.git` and files that look like secrets never go in. A directory that is not in
//! a repository is walked with the same exclusions.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::WalkBuilder;
use sha2::{Digest, Sha256};

use super::{invalid, EntryKind, LuggageLimits, LuggageManifest, ManifestEntry};
use crate::error::{DepotError, ErrorCode};

/// Gitignore lines that always apply. `client.exclude` is read after them, so a `!pattern` there
/// brings a file back. Patterns do not guarantee that no secret gets through.
const SECRETS: &[&str] = &[
    ".env",
    ".env.*",
    "!.env.example",
    "!.env.sample",
    "!.env.template",
    ".envrc",
    "*.pem",
    "*.key",
    "*.p12",
    "*.pfx",
    "*.jks",
    "*.keystore",
    "*.tfstate",
    "*.tfstate.*",
    "id_rsa",
    "id_dsa",
    "id_ecdsa",
    "id_ed25519",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".git-credentials",
    "credentials.json",
    ".ssh/",
    ".aws/",
    ".gnupg/",
    "**/.docker/config.json",
    "**/.cargo/credentials",
    "**/.cargo/credentials.toml",
];

/// Variables that would make git answer for another repository or index than the directory's own,
/// which is what happens when a client runs inside a git hook.
const GIT_REDIRECTS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_NAMESPACE",
];

#[derive(Clone, Copy, Default)]
pub struct PackOptions<'a> {
    pub exclude: &'a [String],
    pub limits: LuggageLimits,
    pub progress: Option<&'a dyn Fn(&str)>,
    pub no_git: bool,
}

#[derive(Clone, Debug)]
pub struct Packed {
    pub manifest: LuggageManifest,
    /// Left out on purpose, so the client can say so: secret patterns, and nested repositories
    /// (ending in `/`) that are not submodules.
    pub excluded: Vec<String>,
}

/// What has to stay the same between reading a file and finishing the archive.
#[derive(PartialEq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    /// Inode, change time and mode where the platform has them.
    unix: (u64, i64, i64, u32),
    link: Option<String>,
}

/// How often a tree that changes underneath is tried before giving up.
const TRIPS: u32 = 3;

/// Packs `root` into a new tar.zst at `archive`, which must not exist and must be outside `root`.
/// Files are streamed, never held in memory. If the tree changes while it is read, the whole pack
/// starts over, and after three tries fails with `luggage_changed`. A failure leaves no archive.
pub fn pack(root: &Path, archive: &Path, options: &PackOptions) -> Result<Packed, DepotError> {
    let root = root.canonicalize().map_err(|e| io_error(root, &e))?;
    let parent = match archive.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    if parent
        .canonicalize()
        .map_err(|e| io_error(parent, &e))?
        .starts_with(&root)
    {
        return Err(DepotError::new(
            ErrorCode::InvalidArgument,
            "the archive cannot be written inside the directory being packed",
        ));
    }
    let mut builder = GitignoreBuilder::new(&root);
    builder
        .case_insensitive(true)
        .map_err(|e| invalid(e.to_string()))?;
    for line in SECRETS
        .iter()
        .copied()
        .chain(options.exclude.iter().map(String::as_str))
    {
        builder.add_line(None, line).map_err(|e| {
            DepotError::new(
                ErrorCode::InvalidConfig,
                format!("exclude pattern {line:?}: {e}"),
            )
        })?;
    }
    let secrets = builder.build().map_err(|e| invalid(e.to_string()))?;
    let mut user = GitignoreBuilder::new(&root);
    user.case_insensitive(true)
        .map_err(|e| invalid(e.to_string()))?;
    for line in options.exclude {
        user.add_line(None, line)
            .map_err(|e| invalid(e.to_string()))?;
    }
    let user = user.build().map_err(|e| invalid(e.to_string()))?;

    let mut trip = 1;
    loop {
        let file = File::options()
            .write(true)
            .create_new(true)
            .open(archive)
            .map_err(|e| io_error(archive, &e))?;
        let result = pack_once(&root, file, &secrets, &user, options);
        if let Err(error) = &result {
            let _ = fs::remove_file(archive);
            if error.code == ErrorCode::LuggageChanged && trip < TRIPS {
                trip += 1;
                continue;
            }
        }
        return result;
    }
}

fn pack_once(
    root: &Path,
    file: File,
    secrets: &Gitignore,
    user: &Gitignore,
    options: &PackOptions,
) -> Result<Packed, DepotError> {
    let (stamps, excluded) = survey(root, secrets, user, options.no_git)?;
    let unread = "0".repeat(64);
    let mut manifest = LuggageManifest::new(
        stamps
            .iter()
            .map(|(path, stamp)| ManifestEntry {
                path: path.clone(),
                kind: match &stamp.link {
                    Some(target) => EntryKind::Symlink {
                        target: target.clone(),
                    },
                    None => EntryKind::File {
                        size: stamp.len,
                        sha256: unread.clone(),
                        executable: stamp.unix.3 & 0o111 != 0,
                    },
                },
            })
            .collect(),
    );
    manifest.check(&options.limits)?;

    let out = |e: io::Error| invalid(format!("writing the archive: {e}"));
    let encoder = zstd::Encoder::new(BufWriter::new(file), 3).map_err(out)?;
    let mut tar = tar::Builder::new(encoder);
    for entry in &mut manifest.entries {
        let mut header = tar::Header::new_gnu();
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        match &mut entry.kind {
            EntryKind::Symlink { target } => {
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_mode(0o777);
                header.set_size(0);
                tar.append_link(&mut header, &entry.path, target.as_str())
                    .map_err(out)?;
            }
            EntryKind::File {
                size,
                sha256,
                executable,
            } => {
                header.set_entry_type(tar::EntryType::Regular);
                header.set_mode(if *executable { 0o755 } else { 0o644 });
                header.set_size(*size);
                let path = root.join(&entry.path);
                let source = File::open(&path).map_err(|e| gone(&path, &e))?;
                let mut source = Hashing {
                    inner: source.take(*size),
                    hash: Sha256::new(),
                    read: 0,
                };
                tar.append_data(&mut header, &entry.path, &mut source)
                    .map_err(out)?;
                if source.read != *size {
                    return Err(changed(&entry.path));
                }
                *sha256 = source
                    .hash
                    .finalize()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
            }
        }
        if let Some(progress) = options.progress {
            progress(&entry.path);
        }
    }
    tar.into_inner()
        .and_then(zstd::Encoder::finish)
        .and_then(|mut w| w.flush())
        .map_err(out)?;
    let (after, _) = survey(root, secrets, user, options.no_git)?;
    if after != stamps {
        let path = stamps
            .keys()
            .chain(after.keys())
            .find(|p| stamps.get(*p) != after.get(*p))
            .map_or("", String::as_str);
        return Err(changed(path));
    }
    Ok(Packed { manifest, excluded })
}

fn survey(
    root: &Path,
    secrets: &Gitignore,
    user: &Gitignore,
    no_git: bool,
) -> Result<(BTreeMap<String, Stamp>, Vec<String>), DepotError> {
    let mut paths = BTreeSet::new();
    let mut excluded = Vec::new();
    if !no_git && in_repository(root)? {
        list_git(root, "", &mut paths, &mut excluded)?;
    } else {
        list_plain(root, &mut paths)?;
    }
    let mut stamps = BTreeMap::new();
    for path in paths {
        if path
            .split('/')
            .any(|part| part.eq_ignore_ascii_case(".git"))
        {
            continue;
        }
        let secret = secrets
            .matched_path_or_any_parents(&path, false)
            .is_ignore();
        let user_excluded = user.matched_path_or_any_parents(&path, false).is_ignore();
        let credential = |text: &str| {
            [
                "token",
                "auth",
                "password",
                "pass",
                "secret",
                "key",
                "npm_",
                "ghp_",
                "gho_",
                "github_pat_",
                "glpat-",
            ]
            .iter()
            .any(|word| text.contains(word))
        };
        let references_only = secret
            && !user_excluded
            && path
                .rsplit('/')
                .next()
                .is_some_and(|name| name.eq_ignore_ascii_case(".npmrc"))
            && !path.rsplit_once('/').is_some_and(|(parent, _)| {
                secrets
                    .matched_path_or_any_parents(parent, true)
                    .is_ignore()
            })
            && fs::read_to_string(root.join(&path)).is_ok_and(|text| {
                let text = text.trim_start_matches('\u{feff}').to_ascii_lowercase();
                let mut unreferenced = String::new();
                let mut rest = text.as_str();
                while let Some(start) = rest.find("${") {
                    unreferenced.push_str(&rest[..start]);
                    let Some(end) = rest[start..].find('}') else {
                        rest = &rest[start..];
                        break;
                    };
                    rest = &rest[start + end + 1..];
                }
                unreferenced.push_str(rest);
                text.len() <= 64 * 1024
                    && ["npm_", "ghp_", "gho_", "github_pat_", "glpat-"]
                        .iter()
                        .all(|prefix| !unreferenced.contains(prefix))
                    && text.split(['\r', '\n']).map(str::trim).all(|line| {
                        if line.is_empty() {
                            return true;
                        }
                        if line.starts_with(['#', ';']) || line.starts_with('[') {
                            return !credential(line) && !line.contains('@');
                        }
                        let Some((key, value)) = line.split_once('=') else {
                            return false;
                        };
                        let (key, value) = (key.trim(), value.trim());
                        if key.trim_start_matches('@').contains('@') {
                            return false;
                        }
                        let reference = value
                            .strip_prefix("${")
                            .and_then(|rest| rest.strip_suffix('}'))
                            .map(|name| name.trim_end_matches('?'))
                            .is_some_and(|name| {
                                !name.starts_with(|c: char| c.is_ascii_digit())
                                    && !name.is_empty()
                                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                            });
                        if reference || matches!(value, "true" | "false") {
                            return true;
                        }
                        !credential(key) && !credential(value) && !value.contains('@')
                    })
            });
        if secret && !references_only {
            if root.join(&path).symlink_metadata().is_ok() {
                excluded.push(path);
            }
            continue;
        }
        if let Some(stamp) = stamp(root, &path)? {
            stamps.insert(path, stamp);
        }
    }
    excluded.sort();
    Ok((stamps, excluded))
}

/// `None` when the path is not there as a file or link any more: a tracked file that was deleted, or
/// replaced by a directory, or whose parent is now a link (reading through it could leave the tree).
fn stamp(root: &Path, path: &str) -> Result<Option<Stamp>, DepotError> {
    let mut full = root.to_path_buf();
    let mut parts = path.split('/').peekable();
    let meta = loop {
        let Some(part) = parts.next() else {
            return Ok(None);
        };
        full.push(part);
        let meta = match full.symlink_metadata() {
            Ok(meta) => meta,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                return Ok(None)
            }
            Err(e) => return Err(io_error(&full, &e)),
        };
        if parts.peek().is_none() {
            break meta;
        }
        if !meta.is_dir() {
            return Ok(None);
        }
    };
    if meta.is_dir() {
        return Ok(None);
    }
    let link = if meta.is_symlink() {
        let target = fs::read_link(&full).map_err(|e| gone(&full, &e))?;
        let target = target
            .into_os_string()
            .into_string()
            .map_err(|_| invalid(format!("the target of symlink {path:?} is not UTF-8")))?;
        Some(target)
    } else if meta.is_file() {
        None
    } else {
        return Err(invalid(format!(
            "{path:?} is a special file (pipe, socket or device)"
        )));
    };
    Ok(Some(Stamp {
        len: meta.len(),
        modified: meta.modified().ok(),
        unix: unix_stamp(&meta),
        link,
    }))
}

#[cfg(unix)]
fn unix_stamp(meta: &Metadata) -> (u64, i64, i64, u32) {
    use std::os::unix::fs::MetadataExt;
    (meta.ino(), meta.ctime(), meta.ctime_nsec(), meta.mode())
}

#[cfg(not(unix))]
fn unix_stamp(_: &Metadata) -> (u64, i64, i64, u32) {
    (0, 0, 0, 0)
}

fn git(dir: &Path, args: &[&str]) -> io::Result<std::process::Output> {
    let mut command = Command::new("git");
    // `core.fsmonitor` names a program git would run; a repository's config must not get that.
    command
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.fsmonitor=false"])
        .args(args);
    for name in GIT_REDIRECTS {
        command.env_remove(name);
    }
    command.output()
}

/// A directory with a `.git` above it that git cannot read is an error, not a plain directory:
/// walking it would ignore the repository's rules.
fn in_repository(root: &Path) -> Result<bool, DepotError> {
    let marked = root
        .ancestors()
        .any(|dir| dir.join(".git").symlink_metadata().is_ok());
    match git(root, &["rev-parse", "--is-inside-work-tree"]) {
        Ok(out) if out.status.success() && out.stdout.starts_with(b"true") => Ok(true),
        Ok(out) if marked => Err(invalid(format!(
            "git cannot read the worktree at {}: {}",
            root.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ))),
        Err(e) if marked => Err(invalid(format!("cannot run git: {e}"))),
        _ => Ok(false),
    }
}

/// NUL separated records of `git ls-files`, relative to `dir`.
fn ls_files(dir: &Path, args: &[&str]) -> Result<Vec<String>, DepotError> {
    let mut all = vec!["ls-files", "-z"];
    all.extend_from_slice(args);
    let out = git(dir, &all).map_err(|e| invalid(format!("cannot run git: {e}")))?;
    if !out.status.success() {
        return Err(invalid(format!(
            "git ls-files failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    out.stdout
        .split(|b| *b == 0)
        .filter(|record| !record.is_empty())
        .map(|record| {
            String::from_utf8(record.to_vec()).map_err(|e| {
                invalid(format!(
                    "a file name is not UTF-8: {}",
                    String::from_utf8_lossy(e.as_bytes())
                ))
            })
        })
        .collect()
}

fn list_git(
    dir: &Path,
    prefix: &str,
    paths: &mut BTreeSet<String>,
    excluded: &mut Vec<String>,
) -> Result<(), DepotError> {
    for record in ls_files(dir, &["--stage"])? {
        // `<mode> <object> <stage>\t<path>`
        let Some((info, path)) = record.split_once('\t') else {
            return Err(invalid(format!(
                "unexpected git ls-files record {record:?}"
            )));
        };
        if info.starts_with("160000 ") {
            // A submodule. One that is not checked out has nothing to send.
            let sub = dir.join(path);
            if sub.join(".git").symlink_metadata().is_ok() {
                list_git(&sub, &format!("{prefix}{path}/"), paths, excluded)?;
            }
        } else {
            paths.insert(format!("{prefix}{path}"));
        }
    }
    for path in ls_files(dir, &["--others", "--exclude-standard"])? {
        // A trailing slash is another repository inside this one, for example a second linked
        // worktree. Its files belong to whoever works there.
        if path.ends_with('/') {
            excluded.push(format!("{prefix}{path}"));
        } else {
            paths.insert(format!("{prefix}{path}"));
        }
    }
    Ok(())
}

/// For input outside git: the walk honours `.gitignore` and `.ignore` files below the root, and
/// skips build and dependency folders that a repository would normally ignore.
fn list_plain(root: &Path, paths: &mut BTreeSet<String>) -> Result<(), DepotError> {
    let walk = WalkBuilder::new(root)
        .hidden(false)
        .parents(false)
        .git_global(false)
        .require_git(false)
        .filter_entry(|e| {
            !(e.depth() > 0
                && e.file_type().is_some_and(|t| t.is_dir())
                && [".git", "target", "node_modules"]
                    .iter()
                    .any(|name| e.file_name() == *name))
        })
        .build();
    for entry in walk {
        let entry = entry.map_err(|e| invalid(format!("walking {}: {e}", root.display())))?;
        if entry.file_type().is_none_or(|t| t.is_dir()) {
            continue;
        }
        let relative: PathBuf = entry
            .path()
            .strip_prefix(root)
            .map_err(|e| invalid(e.to_string()))?
            .into();
        let parts: Option<Vec<&str>> = relative.iter().map(|part| part.to_str()).collect();
        let parts = parts
            .ok_or_else(|| invalid(format!("a file name is not UTF-8: {}", relative.display())))?;
        paths.insert(parts.join("/"));
    }
    Ok(())
}

struct Hashing<R> {
    inner: R,
    hash: Sha256,
    read: u64,
}

impl<R: Read> Read for Hashing<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.hash.update(&buf[..n]);
        self.read += n as u64;
        Ok(n)
    }
}

fn changed(path: &str) -> DepotError {
    DepotError::new(
        ErrorCode::LuggageChanged,
        format!("{path:?} changed while the luggage was taken; stop editing the workspace and submit again"),
    )
}

fn io_error(path: &Path, error: &io::Error) -> DepotError {
    invalid(format!("{}: {error}", path.display()))
}

/// Like [`io_error`], for a path that was there a moment ago.
fn gone(path: &Path, error: &io::Error) -> DepotError {
    if error.kind() == io::ErrorKind::NotFound {
        changed(&path.to_string_lossy())
    } else {
        io_error(path, error)
    }
}
