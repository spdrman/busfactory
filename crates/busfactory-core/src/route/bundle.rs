//! `.busfactory` bundles (#271): a set of routes in one file, for packaging and sharing.
//!
//! A bundle is a plain, uncompressed tar (POSIX ustar) with a `.busfactory` extension, the way a
//! `.docx` is a zip. The layout is fixed and nothing else is read:
//!
//! ```text
//! manifest.toml            format = 2, name, description, routes = [...], drivers = [...]
//! routes/<name>.toml    one per route the manifest lists
//! drivers/<name>.md         optional, one per driver the manifest lists
//! README or README.md      optional
//! ```
//!
//! A bundle is input from someone else, so it is read in memory, never unpacked to disk, with
//! hard limits, and refused whole at the first thing that is not exactly that layout.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{valid_name, validate, Route, MAX_STOPS};
use crate::driver::{def, DefSource, PermissionMode, Scope};
use crate::ids::DriverName;
use crate::persist::fs::{
    commit_staged, create_private_dir, read_regular, stage_private, version_refusal, ReadError,
};
use crate::Redactor;

/// The file extension, without the dot. A bundle is `<name>.busfactory`, never a bare `.busfactory` (that
/// is the project directory's name).
pub const EXTENSION: &str = "busfactory";

/// The `format` a manifest has to say.
pub const FORMAT: u32 = 2;

/// The most a bundle file may be, headers and padding included.
pub const MAX_BUNDLE_BYTES: usize = 1024 * 1024;

/// The most entries (files and the two directories) a bundle may hold.
pub const MAX_ENTRIES: usize = 64;

/// The most bundles one directory is read for; past this a bundle is a row that says so.
pub const MAX_BUNDLES_PER_DIR: usize = 64;

/// The most any one file inside a bundle may be: the `route_create` cap.
pub const MAX_FILE_BYTES: usize = super::MAX_BYTES;

/// `manifest.toml`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: u32,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub routes: Vec<String>,
    #[serde(default)]
    pub drivers: Vec<String>,
}

/// What a bundle holds once every check has passed. Texts are the exact bytes of the files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bundle {
    pub manifest: Manifest,
    /// `(name, text)` in the manifest's order.
    pub routes: Vec<(String, String)>,
    /// `(name, text)` in the manifest's order.
    pub drivers: Vec<(String, String)>,
    /// `(file name, text)`.
    pub readme: Option<(String, String)>,
}

/// Why a bundle was refused. Nothing of a refused bundle is listed, run or written.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum BundleError {
    #[error("the bundle is {0} bytes, the most is {MAX_BUNDLE_BYTES}")]
    TooBig(u64),
    #[error("the bundle has more than {MAX_ENTRIES} entries")]
    TooManyEntries,
    #[error("the bundle is cut short or not a tar file: {0}")]
    Truncated(String),
    #[error("a tar header is not valid: {0}")]
    BadHeader(String),
    #[error("{0} is a link; a bundle holds plain files only")]
    Link(String),
    #[error("{0} is a device, fifo or other special file; a bundle holds plain files only")]
    Special(String),
    #[error("{0} is an absolute path")]
    Absolute(String),
    #[error("{0} climbs out with `..`")]
    Traversal(String),
    #[error("{0} is not part of the bundle layout (manifest.toml, routes/<name>.toml, drivers/<name>.md, README)")]
    Outside(String),
    #[error("{0} is in the bundle twice")]
    Duplicate(String),
    #[error("{0} is {1} bytes, the most for one file is {MAX_FILE_BYTES}")]
    EntryTooBig(String, u64),
    #[error("`{0}` is not a name: lowercase letters, digits, - and _, starting with a letter or digit, 64 at most")]
    BadName(String),
    #[error("{0} is not UTF-8 text")]
    NotUtf8(String),
    #[error("{0} contains something that looks like a credential")]
    Credential(String),
    #[error("manifest.toml: {0}")]
    Manifest(String),
    #[error("routes/{0}.toml: {1}")]
    Route(String, String),
    #[error("drivers/{0}.md: {1}")]
    Driver(String, String),
    #[error("{0}: {1}")]
    Io(String, String),
    #[error("{0} holds a control character (an escape sequence would reach a terminal)")]
    Control(String),
    #[error("{0}")]
    Version(String),
}

/// A tar block.
const BLOCK: usize = 512;

/// `text` with every control character written as an escape, for an error message: a name from a
/// bundle never reaches a terminal raw.
fn esc(text: &str) -> String {
    text.chars()
        .flat_map(|c| -> Box<dyn Iterator<Item = char>> {
            if c.is_control() {
                Box::new(c.escape_default())
            } else {
                Box::new(std::iter::once(c))
            }
        })
        .collect()
}

/// A control character other than tab, newline and carriage return.
fn control(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
}

/// Whether any string inside `v` holds a control character (for a parsed driver definition).
fn control_in(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::String(s) => control(s),
        serde_json::Value::Array(a) => a.iter().any(control_in),
        serde_json::Value::Object(o) => o.iter().any(|(k, v)| control(k) || control_in(v)),
        _ => false,
    }
}

/// What one header says, once it has passed the header checks.
enum Kind {
    File,
    Dir,
}

/// Up to the first NUL. Bytes after it are refused: a name field that says one thing to this
/// reader and another to a tool that reads the whole field is a trick, not a tar.
fn field(raw: &[u8], what: &str) -> Result<Vec<u8>, BundleError> {
    let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
    if raw[end..].iter().any(|b| *b != 0) {
        return Err(BundleError::BadHeader(format!(
            "the {what} field has bytes after its end"
        )));
    }
    Ok(raw[..end].to_vec())
}

/// An octal number field: leading spaces, digits, then NUL or space to the end. The base-256 form
/// (high bit set) exists only for sizes no bundle can have, so it is refused.
fn octal(raw: &[u8], what: &str) -> Result<u64, BundleError> {
    let bad = || BundleError::BadHeader(format!("the {what} field is not an octal number"));
    if raw.first().is_some_and(|b| b & 0x80 != 0) {
        return Err(BundleError::BadHeader(format!(
            "the {what} field is in base-256 form"
        )));
    }
    let start = raw.iter().position(|b| *b != b' ').unwrap_or(raw.len());
    let digits = raw[start..]
        .iter()
        .take_while(|b| (b'0'..=b'7').contains(*b))
        .count();
    if digits == 0 || raw[start + digits..].iter().any(|b| *b != 0 && *b != b' ') {
        return Err(bad());
    }
    raw[start..start + digits]
        .iter()
        .try_fold(0u64, |n, d| {
            n.checked_mul(8)?.checked_add(u64::from(d - b'0'))
        })
        .ok_or_else(bad)
}

/// Where an entry sits in the layout: the key that makes two spellings of one thing a duplicate,
/// or the refusal. `path` has passed the absolute and `..` checks.
fn place(path: &str, kind: &Kind) -> Result<String, BundleError> {
    let outside = || BundleError::Outside(path.to_owned());
    if let Kind::Dir = kind {
        return match path.trim_end_matches('/') {
            d @ ("routes" | "drivers") => Ok(format!("{d}/")),
            _ => Err(outside()),
        };
    }
    match path {
        "manifest.toml" => return Ok(path.to_owned()),
        "README" | "README.md" => return Ok("README".to_owned()),
        _ => {}
    }
    let named = |dir: &str, ext: &str| -> Option<Result<String, BundleError>> {
        let stem = path.strip_prefix(dir)?.strip_suffix(ext)?;
        if stem.contains('/') {
            return Some(Err(outside()));
        }
        Some(if valid_name(stem) {
            Ok(path.to_owned())
        } else {
            Err(BundleError::BadName(stem.to_owned()))
        })
    };
    named("routes/", ".toml")
        .or_else(|| named("drivers/", ".md"))
        .unwrap_or_else(|| Err(outside()))
}

/// The entries of the tar, with every header check: `(path, data)` of each file in archive order. A
/// file outside the layout is left out and the first such is put in `outside`.
fn entries<'a>(
    bytes: &'a [u8],
    outside: &mut Option<BundleError>,
) -> Result<Vec<(String, &'a [u8])>, BundleError> {
    if bytes.len() > MAX_BUNDLE_BYTES {
        return Err(BundleError::TooBig(bytes.len() as u64));
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut at = 0usize;
    loop {
        let Some(h) = bytes.get(at..at + BLOCK) else {
            return Err(BundleError::Truncated(if at == 0 {
                "empty".into()
            } else {
                "it ends before the end-of-archive marker".into()
            }));
        };
        if h.iter().all(|b| *b == 0) {
            // The end: a second zero block, then nothing but zero padding.
            let Some(next) = bytes.get(at + BLOCK..at + 2 * BLOCK) else {
                return Err(BundleError::Truncated(
                    "the end-of-archive marker is one block short".into(),
                ));
            };
            if next.iter().any(|b| *b != 0) || bytes[at + 2 * BLOCK..].iter().any(|b| *b != 0) {
                return Err(BundleError::BadHeader(
                    "there is data after the end-of-archive marker".into(),
                ));
            }
            return Ok(out);
        }
        if seen.len() >= MAX_ENTRIES {
            return Err(BundleError::TooManyEntries);
        }
        let stored = octal(&h[148..156], "checksum")?;
        let sum: u64 = h
            .iter()
            .enumerate()
            .map(|(i, b)| u64::from(if (148..156).contains(&i) { b' ' } else { *b }))
            .sum();
        if stored != sum {
            return Err(BundleError::BadHeader(
                "a header checksum does not match".into(),
            ));
        }
        if &h[257..263] != b"ustar\0" && &h[257..265] != b"ustar  \0" {
            return Err(BundleError::BadHeader("not a ustar header".into()));
        }
        let (name, prefix) = (field(&h[..100], "name")?, field(&h[345..500], "prefix")?);
        let raw = if prefix.is_empty() {
            name
        } else {
            [prefix, b"/".to_vec(), name].concat()
        };
        let path = String::from_utf8(raw)
            .map_err(|e| BundleError::NotUtf8(esc(&String::from_utf8_lossy(e.as_bytes()))))?;
        if control(&path) {
            return Err(BundleError::Control(esc(&path)));
        }
        let kind = match h[156] {
            b'0' | 0 => Kind::File,
            b'5' => Kind::Dir,
            b'1' | b'2' => return Err(BundleError::Link(path)),
            b'3' | b'4' | b'6' | b'7' => return Err(BundleError::Special(path)),
            other => {
                return Err(BundleError::BadHeader(format!(
                    "{path}: entry type {:?} is not a plain file",
                    other as char
                )))
            }
        };
        if path.is_empty() {
            return Err(BundleError::BadHeader("an entry has no name".into()));
        }
        if path.starts_with('/') {
            return Err(BundleError::Absolute(path));
        }
        if path.split('/').any(|c| c == "..") {
            return Err(BundleError::Traversal(path));
        }
        let in_layout = match place(&path, &kind) {
            Ok(key) => {
                if !seen.insert(key) {
                    return Err(BundleError::Duplicate(path));
                }
                true
            }
            Err(e @ BundleError::Outside(_)) => {
                outside.get_or_insert(e);
                false
            }
            Err(e) => return Err(e),
        };
        let size = octal(&h[124..136], "size")?;
        if size > MAX_FILE_BYTES as u64 {
            return Err(BundleError::EntryTooBig(path, size));
        }
        let size = size as usize;
        if let Kind::Dir = kind {
            if size != 0 {
                return Err(BundleError::BadHeader(format!(
                    "{path} is a directory with data"
                )));
            }
            at += BLOCK;
            continue;
        }
        let data = bytes
            .get(at + BLOCK..at + BLOCK + size)
            .ok_or_else(|| BundleError::Truncated(format!("{path} is cut short")))?;
        at += BLOCK + size.div_ceil(BLOCK) * BLOCK;
        if in_layout {
            out.push((path, data));
        }
    }
}

/// The manifest's list against what is in the bundle: both ways, no name twice.
fn matches(listed: &[String], present: &[(String, String)], what: &str) -> Result<(), BundleError> {
    let mut seen = BTreeSet::new();
    for n in listed {
        if !valid_name(n) {
            return Err(BundleError::BadName(esc(n)));
        }
        if !seen.insert(n.as_str()) {
            return Err(BundleError::Duplicate(format!(
                "{n} in the manifest's {what}"
            )));
        }
        if !present.iter().any(|(p, _)| p == n) {
            return Err(BundleError::Manifest(format!(
                "{what} lists {n}, which is not in the bundle"
            )));
        }
    }
    if let Some((p, _)) = present.iter().find(|(p, _)| !seen.contains(p.as_str())) {
        return Err(BundleError::Manifest(format!(
            "{p} is in the bundle and not in {what}"
        )));
    }
    Ok(())
}

/// Reads a bundle from its bytes. Every limit and refusal of the module comment applies, and
/// nothing is written anywhere.
pub fn read(bytes: &[u8], redactor: &Redactor) -> Result<Bundle, BundleError> {
    read_named(bytes, redactor, "the bundle")
}

fn read_named(bytes: &[u8], redactor: &Redactor, name: &str) -> Result<Bundle, BundleError> {
    let mut manifest = None;
    let (mut routes, mut drivers, mut readme) = (Vec::new(), Vec::new(), None);
    let mut outside = None;
    let found = entries(bytes, &mut outside)?;
    let marked = found
        .iter()
        .find(|(path, _)| path == "manifest.toml")
        .and_then(|(_, data)| std::str::from_utf8(data).ok())
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|table| table.get("format")?.as_integer());
    if let Some(said) = marked.and_then(|format| {
        version_refusal(
            Path::new(name),
            u64::try_from(format).unwrap_or(0),
            u64::from(FORMAT),
        )
    }) {
        return Err(BundleError::Version(said));
    }
    if let Some(refused) = outside {
        return Err(refused);
    }
    for (path, data) in found {
        let text = std::str::from_utf8(data).map_err(|_| BundleError::NotUtf8(path.clone()))?;
        if redactor.redact(text) != text {
            return Err(BundleError::Credential(path));
        }
        if control(text) {
            return Err(BundleError::Control(path));
        }
        let text = text.to_owned();
        if path == "manifest.toml" {
            manifest = Some(text);
        } else if path.starts_with("README") {
            readme = Some((path, text));
        } else if let Some(n) = path
            .strip_prefix("routes/")
            .and_then(|p| p.strip_suffix(".toml"))
        {
            routes.push((n.to_owned(), text));
        } else if let Some(n) = path
            .strip_prefix("drivers/")
            .and_then(|p| p.strip_suffix(".md"))
        {
            drivers.push((n.to_owned(), text));
        }
    }
    let manifest =
        manifest.ok_or_else(|| BundleError::Manifest("there is no manifest.toml".into()))?;
    let manifest: Manifest =
        toml::from_str(&manifest).map_err(|e| BundleError::Manifest(e.message().to_owned()))?;
    if control(&manifest.name) || control(&manifest.description) {
        return Err(BundleError::Control("manifest.toml".into()));
    }
    if !valid_name(&manifest.name) {
        return Err(BundleError::BadName(esc(&manifest.name)));
    }
    if manifest.routes.is_empty() {
        return Err(BundleError::Manifest("it lists no routes".into()));
    }
    matches(&manifest.routes, &routes, "routes")?;
    matches(&manifest.drivers, &drivers, "drivers")?;
    for (name, text) in &routes {
        let wf = Route::parse(name, text)
            .map_err(|e| BundleError::Route(name.clone(), e.to_string()))?;
        if wf.name != *name {
            return Err(BundleError::Route(
                name.clone(),
                format!(
                    "its name field says {:?}, so it would run under another name",
                    wf.name
                ),
            ));
        }
        let texts = std::iter::once(wf.description.as_str()).chain(
            wf.stops
                .iter()
                .flat_map(|s| std::iter::once(s.prompt.as_str()).chain(s.gate.as_deref())),
        );
        if texts.into_iter().any(control) {
            return Err(BundleError::Control(format!("routes/{name}.toml")));
        }
        if wf.stops.len() > MAX_STOPS {
            return Err(BundleError::Route(
                name.clone(),
                format!("{} stops, the most is {MAX_STOPS}", wf.stops.len()),
            ));
        }
    }
    for (name, text) in &drivers {
        let source = DefSource {
            path: None,
            scope: Scope::Project,
        };
        let (d, _) = def::parse(text, source)
            .map_err(|e| BundleError::Driver(name.clone(), e.to_string()))?;
        if serde_json::to_value(&d).is_ok_and(|v| control_in(&v)) {
            return Err(BundleError::Control(format!("drivers/{name}.md")));
        }
        if d.name.as_str() != name {
            return Err(BundleError::Driver(
                name.clone(),
                format!("the definition is named {}", d.name),
            ));
        }
    }
    let order = |list: &[String], mut found: Vec<(String, String)>| {
        list.iter()
            .filter_map(|n| {
                found
                    .iter()
                    .position(|(p, _)| p == n)
                    .map(|i| found.swap_remove(i))
            })
            .collect()
    };
    Ok(Bundle {
        routes: order(&manifest.routes, routes),
        drivers: order(&manifest.drivers, drivers),
        manifest,
        readme,
    })
}

/// Reads the bundle at `path`: a regular file of at most `MAX_BUNDLE_BYTES` (checked on the open
/// file, opened without blocking, so a fifo or a device is refused at once), then `read`.
pub fn read_file(path: &Path, redactor: &Redactor) -> Result<Bundle, BundleError> {
    let bytes = read_regular(path, MAX_BUNDLE_BYTES as u64).map_err(|e| match e {
        ReadError::TooBig(n, _) => BundleError::TooBig(n),
        e => BundleError::Io(path.display().to_string(), e.to_string()),
    })?;
    read_named(&bytes, redactor, &path.display().to_string())
}

/// One ustar entry with fixed metadata.
fn put(out: &mut Vec<u8>, path: &str, data: &[u8]) {
    let mut h = [0u8; BLOCK];
    h[..path.len()].copy_from_slice(path.as_bytes());
    h[100..108].copy_from_slice(b"0000644\0");
    h[108..116].copy_from_slice(b"0000000\0");
    h[116..124].copy_from_slice(b"0000000\0");
    h[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
    h[136..148].copy_from_slice(b"00000000000\0");
    h[156] = b'0';
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h[148..156].copy_from_slice(b"        ");
    let sum: u32 = h.iter().map(|b| u32::from(*b)).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    out.extend_from_slice(&h);
    out.extend_from_slice(data);
    out.resize(out.len().div_ceil(BLOCK) * BLOCK, 0);
}

/// Builds a bundle: `manifest.toml`, then each route and driver, then the README, as ustar
/// entries with fixed metadata (mode 0644, owner 0, time 0), so the same input gives the same
/// bytes. The result is read back with `read` before it is returned, so `pack` never makes a
/// bundle that `install` would refuse for its shape.
pub fn pack(
    name: &str,
    description: &str,
    routes: &[(String, String)],
    drivers: &[(String, String)],
    readme: Option<(&str, &str)>,
    redactor: &Redactor,
) -> Result<Vec<u8>, BundleError> {
    for n in std::iter::once(name).chain(routes.iter().chain(drivers).map(|(n, _)| n.as_str())) {
        if !valid_name(n) {
            return Err(BundleError::BadName(n.to_owned()));
        }
    }
    if readme.is_some_and(|(f, _)| f != "README" && f != "README.md") {
        return Err(BundleError::Outside(
            readme.map(|(f, _)| f.to_owned()).unwrap_or_default(),
        ));
    }
    let manifest = Manifest {
        format: FORMAT,
        name: name.to_owned(),
        description: description.to_owned(),
        routes: routes.iter().map(|(n, _)| n.clone()).collect(),
        drivers: drivers.iter().map(|(n, _)| n.clone()).collect(),
    };
    let manifest = toml::to_string(&manifest).map_err(|e| BundleError::Manifest(e.to_string()))?;
    let mut out = Vec::new();
    put(&mut out, "manifest.toml", manifest.as_bytes());
    for (n, text) in routes {
        put(&mut out, &format!("routes/{n}.toml"), text.as_bytes());
    }
    for (n, text) in drivers {
        put(&mut out, &format!("drivers/{n}.md"), text.as_bytes());
    }
    if let Some((f, text)) = readme {
        put(&mut out, f, text.as_bytes());
    }
    out.extend_from_slice(&[0u8; 2 * BLOCK]);
    read(&out, redactor)?;
    Ok(out)
}

/// Where `install` writes and what it may write.
pub struct Install<'a> {
    /// The scope's `routes` directory (`<project>/.busfactory/routes` or `<config>/routes`).
    pub routes_dir: PathBuf,
    /// The scope's `drivers` directory.
    pub drivers_dir: PathBuf,
    /// The drivers a stop may name, besides the bundle's own.
    pub roster: &'a [DriverName],
    /// Replace files that are already there.
    pub force: bool,
    /// Trust the bundle's gates (and driver hooks): the `--allow gates` of a write.
    pub allow_gates: bool,
}

/// Why `install` wrote nothing.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum InstallError {
    #[error(transparent)]
    Bundle(#[from] BundleError),
    #[error("routes/{0}.toml does not validate: {1}")]
    Invalid(String, String),
    #[error("route {0}, stop {1} has a gate, a shell command busfactory runs as you ({2}); install with --allow gates to trust it")]
    Gate(String, usize, String),
    #[error("driver {0} has hooks or a permission mode, which run or allow commands as you; install with --allow gates to trust it")]
    DriverPowers(String),
    #[error("{} exist(s), install with --force to replace", .0.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", "))]
    Exists(Vec<PathBuf>),
    #[error("the bundle's driver {0} has the name of a built-in driver and would replace it for every session; install with --force to do that")]
    ShadowsBuiltin(String),
    #[error("{0} is not a plain file or directory, refusing to write through it")]
    NotPlain(PathBuf),
    #[error("{0}")]
    Io(String),
}

/// Unpacks a bundle into loose files, through the checks `route_create` makes (name, 64 KiB,
/// 32 stops, `validate` against the roster, credentials, the gate rule) plus the bundle's own.
/// Every check runs before anything touches the disk; then the files are written atomically with
/// mode 0600, byte for byte as they are in the bundle. Returns the paths written.
pub fn install(
    bytes: &[u8],
    to: &Install<'_>,
    redactor: &Redactor,
) -> Result<Vec<PathBuf>, InstallError> {
    let bundle = read(bytes, redactor)?;
    let mut roster = to.roster.to_vec();
    roster.extend(
        bundle
            .drivers
            .iter()
            .filter_map(|(n, _)| DriverName::new(n).ok()),
    );
    for (name, text) in &bundle.routes {
        let found = validate(text, name, &roster);
        if !found.ok {
            let lines: Vec<String> = found
                .errors
                .iter()
                .map(|p| {
                    format!(
                        "{}{}",
                        p.stop.map_or(String::new(), |n| format!("stop {n}: ")),
                        p.message
                    )
                })
                .collect();
            return Err(InstallError::Invalid(name.clone(), lines.join("; ")));
        }
        if !to.allow_gates {
            let wf = Route::parse(name, text)
                .map_err(|e| InstallError::Invalid(name.clone(), e.to_string()))?;
            if let Some((i, stop)) = wf.stops.iter().enumerate().find(|(_, s)| s.gate.is_some()) {
                let command = stop.gate.as_deref().unwrap_or_default().trim().to_owned();
                return Err(InstallError::Gate(name.clone(), i + 1, command));
            }
        }
    }
    let builtins = crate::driver::builtin::names();
    for (name, text) in &bundle.drivers {
        if !to.force && builtins.iter().any(|b| b.as_str() == name) {
            return Err(InstallError::ShadowsBuiltin(name.clone()));
        }
        let source = DefSource {
            path: None,
            scope: Scope::Project,
        };
        let (d, _) = def::parse(text, source)
            .map_err(|e| InstallError::Invalid(name.clone(), e.to_string()))?;
        // What a driver can do as you without asking: hooks and `done_when` (both run shell
        // commands), a permission mode, an account it
        // spends on or falls back to, a prompt it starts with, the user's cross-project memory.
        let powers = !d.hooks.is_empty()
            || d.done.done_when.is_some()
            || d.permission_mode != PermissionMode::Default
            || d.account.is_some()
            || d.fallback.as_ref().is_some_and(|f| !f.is_empty())
            || d.memory == Some(crate::driver::MemoryScope::User)
            || d.initial_prompt.is_some();
        if !to.allow_gates && powers {
            return Err(InstallError::DriverPowers(name.clone()));
        }
    }

    let mut files: Vec<(PathBuf, &str)> = Vec::new();
    files.extend(
        bundle
            .routes
            .iter()
            .map(|(n, t)| (to.routes_dir.join(format!("{n}.toml")), t.as_str())),
    );
    files.extend(
        bundle
            .drivers
            .iter()
            .map(|(n, t)| (to.drivers_dir.join(format!("{n}.md")), t.as_str())),
    );
    let dirs: Vec<&Path> = std::iter::once(to.routes_dir.as_path())
        .chain((!bundle.drivers.is_empty()).then_some(to.drivers_dir.as_path()))
        .collect();
    // Each directory and its parent (`.busfactory`, or the config directory) has to be a real
    // directory or missing: a symlink at either would send the files somewhere else.
    for dir in dirs.iter().flat_map(|d| [d.parent(), Some(*d)]).flatten() {
        match std::fs::symlink_metadata(dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(InstallError::Io(format!("{}: {e}", dir.display()))),
            Ok(md) if md.file_type().is_symlink() || !md.is_dir() => {
                return Err(InstallError::NotPlain(dir.to_path_buf()))
            }
            Ok(_) => {}
        }
    }
    let mut taken = Vec::new();
    let mut existed = Vec::new();
    for (path, _) in &files {
        match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => existed.push(false),
            Err(e) => return Err(InstallError::Io(format!("{}: {e}", path.display()))),
            Ok(md) if md.file_type().is_symlink() || !md.is_file() => {
                return Err(InstallError::NotPlain(path.clone()))
            }
            Ok(_) if !to.force => taken.push(path.clone()),
            Ok(_) => existed.push(true),
        }
    }
    if !taken.is_empty() {
        return Err(InstallError::Exists(taken));
    }

    // All or nothing: make the directories, stage every file next to its target, then rename
    // them in order. Any failure removes what this call made.
    let mut made: Vec<PathBuf> = Vec::new();
    let undo = |made: &[PathBuf], staged: &[PathBuf], committed: &[PathBuf]| {
        for p in staged.iter().chain(committed) {
            let _ = std::fs::remove_file(p);
        }
        for d in made.iter().rev() {
            let _ = std::fs::remove_dir(d);
        }
    };
    for dir in &dirs {
        for d in [dir.parent(), Some(*dir)].into_iter().flatten() {
            if std::fs::symlink_metadata(d).is_err() {
                if let Err(e) = create_private_dir(d) {
                    undo(&made, &[], &[]);
                    return Err(InstallError::Io(format!("{}: {e}", d.display())));
                }
                made.push(d.to_path_buf());
            }
        }
        // Made or not, it has to resolve to exactly where it says.
        let real = |p: &Path| std::fs::canonicalize(p).ok();
        let want = dir.parent().and_then(|p| {
            Some(
                real(p.parent()?)?
                    .join(p.file_name()?)
                    .join(dir.file_name()?),
            )
        });
        if want.is_none() || real(dir) != want {
            undo(&made, &[], &[]);
            return Err(InstallError::NotPlain(dir.to_path_buf()));
        }
    }
    let mut staged = Vec::new();
    for (path, text) in &files {
        match stage_private(path, text) {
            Ok(tmp) => staged.push(tmp),
            Err(e) => {
                undo(&made, &staged, &[]);
                return Err(InstallError::Io(format!("{}: {e}", path.display())));
            }
        }
    }
    let mut committed = Vec::new();
    for (i, ((path, _), tmp)) in files.iter().zip(&staged).enumerate() {
        if let Err(e) = commit_staged(tmp, path) {
            // A file that was there before (`--force`) cannot be put back; a new one goes.
            let new: Vec<PathBuf> = committed
                .iter()
                .zip(&existed)
                .filter(|(_, e)| !**e)
                .map(|(p, _)| p)
                .cloned()
                .collect();
            undo(&made, &staged[i + 1..], &new);
            return Err(InstallError::Io(format!("{}: {e}", path.display())));
        }
        committed.push(path.clone());
    }
    Ok(committed)
}
