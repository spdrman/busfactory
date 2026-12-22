use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::telemetry::{plain_path, Kind, Remover, Row};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host {
    pub name: String,
    pub ssh: Option<String>,
    pub roots: Vec<String>,
}

pub trait Runner: Send + Sync {
    fn run(&self, host: &Host, script: &str) -> Result<String, String>;
}

pub struct Shell;

impl Runner for Shell {
    fn run(&self, host: &Host, script: &str) -> Result<String, String> {
        let deadline = Duration::from_secs(30 * 60);
        let mut cmd = match &host.ssh {
            None => {
                let mut c = Command::new("sh");
                c.arg("-c").arg(script);
                c
            }
            Some(target) => {
                let mut c = Command::new("ssh");
                c.args([
                    "-o",
                    "BatchMode=yes",
                    "-o",
                    "ConnectTimeout=10",
                    "--",
                    target,
                ])
                .arg(script);
                c
            }
        };
        let mut child = cmd
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut out = child.stdout.take().ok_or("no stdout")?;
        let mut err = child.stderr.take().ok_or("no stderr")?;
        let out_reader = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = out.read_to_string(&mut s);
            s
        });
        let err_reader = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = err.read_to_string(&mut s);
            s
        });
        let started = Instant::now();
        let status = loop {
            match child.try_wait().map_err(|e| e.to_string())? {
                Some(status) => break status,
                None if started.elapsed() > deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("timed out after {} s", deadline.as_secs()));
                }
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        };
        let stdout = out_reader.join().unwrap_or_default();
        let stderr = err_reader.join().unwrap_or_default();
        if status.success() {
            Ok(stdout)
        } else {
            let said = stderr.trim();
            Err(if said.is_empty() {
                format!("exit {}", status.code().unwrap_or(-1))
            } else {
                said.to_owned()
            })
        }
    }
}

pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub fn default_hosts(home: &str) -> Vec<Host> {
    vec![
        Host {
            name: "macbook".into(),
            ssh: None,
            roots: vec![format!("{home}/workspace")],
        },
        Host {
            name: "nas".into(),
            ssh: Some("rom@192.168.0.10".into()),
            roots: vec!["~/workspace".into()],
        },
    ]
}

pub fn hosts_from_env(spec: &str) -> Vec<Host> {
    spec.split(',')
        .filter_map(|item| item.trim().split_once('='))
        .filter(|(name, target)| !name.is_empty() && !target.is_empty())
        .map(|(name, target)| Host {
            name: name.into(),
            ssh: Some(target.into()),
            roots: vec!["~/workspace".into()],
        })
        .collect()
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn millis(t: std::io::Result<SystemTime>) -> Option<u64> {
    t.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
}

fn icloud(path: &str) -> bool {
    ["Mobile Documents", "CloudStorage", "iCloud"]
        .iter()
        .any(|m| path.contains(m))
}

fn walk(path: &Path) -> (u64, u64, u64) {
    let (mut bytes, mut newest, mut count) = (0, 0, 0);
    let mut stack = vec![path.to_path_buf()];
    while let Some(p) = stack.pop() {
        let Ok(md) = fs::symlink_metadata(&p) else {
            continue;
        };
        count += 1;
        newest = newest.max(millis(md.modified()).unwrap_or(0));
        if md.is_dir() {
            if let Ok(rd) = fs::read_dir(&p) {
                stack.extend(rd.flatten().map(|e| e.path()));
            }
        } else {
            bytes += md.len();
        }
    }
    (bytes, newest, count)
}

pub fn scan_local(host: &Host, now_ms: u64, cwds: &[String]) -> Result<Vec<Row>, String> {
    let mut rows = Vec::new();
    for root in &host.roots {
        let entries = fs::read_dir(root).map_err(|e| format!("{root}: {e}"))?;
        for entry in entries.flatten() {
            let path = entry.path();
            let shown = path.to_string_lossy().into_owned();
            if icloud(&shown) {
                continue;
            }
            let Ok(md) = fs::symlink_metadata(&path) else {
                continue;
            };
            let (bytes, newest, _) = walk(&path);
            let kind = if md.is_dir() && !md.file_type().is_symlink() {
                if path.join(".git").exists() {
                    Kind::Worktree
                } else {
                    Kind::Dir
                }
            } else {
                Kind::File
            };
            let modified = millis(md.modified()).unwrap_or(now_ms);
            rows.push(Row {
                host: host.name.clone(),
                session_cwd: cwds
                    .iter()
                    .any(|c| *c == shown || c.starts_with(&format!("{shown}/"))),
                path: shown,
                kind,
                bytes,
                created_ms: millis(md.created()).unwrap_or(modified),
                touched_ms: newest.max(modified),
                session: None,
                container_in_use: false,
                retained: false,
                error: None,
            });
        }
    }
    Ok(rows)
}

fn root_expr(root: &str) -> String {
    match root.strip_prefix("~/") {
        Some(rest) => format!("\"$HOME/{rest}\""),
        None => quote(root),
    }
}

fn remote_scan_script(root: &str) -> String {
    let inner = "cd /scan && for p in * .[!.]*; do [ -e \"$p\" ] || continue; \
kb=$(du -sk \"$p\" 2>/dev/null | cut -f1); b=$(stat -c %W \"$p\" 2>/dev/null || echo 0); \
m=$(find \"$p\" -exec stat -c %Y {} + 2>/dev/null | sort -n | tail -n 1); m=${m:-0}; if [ -d \"$p\" ]; then t=d; else t=f; fi; \
if [ -e \"$p/.git\" ]; then g=g; else g=-; fi; \
printf '%s\\t%s\\t%s\\t%s\\t%s\\t%s\\n' \"$p\" \"${kb:-0}\" \"$b\" \"$m\" \"$t\" \"$g\"; done";
    format!(
        "R={}; printf 'ROOT=%s\\n' \"$R\"; docker run --rm -v \"$R\":/scan:ro alpine sh -c {}",
        root_expr(root),
        quote(inner)
    )
}

pub fn parse_remote_scan(host: &str, text: &str) -> Vec<Row> {
    let mut lines = text.lines();
    let Some(root) = lines.next().and_then(|l| l.strip_prefix("ROOT=")) else {
        return Vec::new();
    };
    lines
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            if f.len() != 6 {
                return None;
            }
            let (kb, birth, mtime): (u64, u64, u64) =
                (f[1].parse().ok()?, f[2].parse().ok()?, f[3].parse().ok()?);
            let kind = match (f[4], f[5]) {
                ("d", "g") => Kind::Worktree,
                ("d", _) => Kind::Dir,
                _ => Kind::File,
            };
            Some(Row {
                host: host.to_owned(),
                path: format!("{root}/{}", f[0]),
                kind,
                bytes: kb * 1024,
                created_ms: if birth == 0 { mtime } else { birth } * 1000,
                touched_ms: mtime * 1000,
                session: None,
                session_cwd: false,
                container_in_use: false,
                retained: false,
                error: None,
            })
        })
        .collect()
}

fn docker_script() -> String {
    [
        "docker ps -a --format 'C\\t{{.Names}}\\t{{.Size}}\\t{{.CreatedAt}}\\t{{.State}}'",
        "docker image ls --format 'I\\t{{.Repository}}:{{.Tag}}\\t{{.Size}}\\t{{.CreatedAt}}'",
        "docker volume ls --format 'V\\t{{.Name}}'",
        "docker ps --no-trunc --format 'U\\t{{.Image}}\\t{{.Mounts}}'",
    ]
    .join("; ")
}

fn parse_size(text: &str) -> u64 {
    let token = text.split_whitespace().next().unwrap_or("");
    let split = token
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(token.len());
    let number: f64 = token[..split].parse().unwrap_or(0.0);
    let unit = match token[split..].to_ascii_lowercase().as_str() {
        "kb" => 1e3,
        "mb" => 1e6,
        "gb" => 1e9,
        "tb" => 1e12,
        _ => 1.0,
    };
    (number * unit).round() as u64
}

fn parse_created(text: &str) -> Option<u64> {
    let mut parts = text.split_whitespace();
    let date = parts.next()?;
    let time = parts.next()?;
    let offset = parts.next().unwrap_or("+0000");
    let d: Vec<i64> = date.split('-').filter_map(|x| x.parse().ok()).collect();
    let t: Vec<i64> = time
        .split(['.', ':'])
        .take(3)
        .filter_map(|x| x.parse().ok())
        .collect();
    if d.len() != 3 || t.len() != 3 {
        return None;
    }
    let (y, m, day) = (d[0] - i64::from(d[1] <= 2), d[1], d[2]);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let sign = if offset.starts_with('-') { -1 } else { 1 };
    let digits = offset.trim_start_matches(['+', '-']);
    let off = if digits.len() == 4 {
        let h: i64 = digits[..2].parse().ok()?;
        let mi: i64 = digits[2..].parse().ok()?;
        sign * (h * 3600 + mi * 60)
    } else {
        0
    };
    let secs = days * 86_400 + t[0] * 3600 + t[1] * 60 + t[2] - off;
    u64::try_from(secs).ok().map(|s| s * 1000)
}

pub fn parse_docker(host: &str, text: &str, now_ms: u64) -> Vec<Row> {
    let lines: Vec<Vec<&str>> = text.lines().map(|l| l.split('\t').collect()).collect();
    let used_images: Vec<&str> = lines
        .iter()
        .filter(|f| f[0] == "U" && f.len() >= 2)
        .map(|f| f[1])
        .collect();
    let mounted: Vec<&str> = lines
        .iter()
        .filter(|f| f[0] == "U" && f.len() >= 3)
        .flat_map(|f| f[2].split(','))
        .collect();
    let row = |name: &str, kind, bytes, at: u64, in_use| Row {
        host: host.to_owned(),
        path: name.to_owned(),
        kind,
        bytes,
        created_ms: at,
        touched_ms: at,
        session: None,
        session_cwd: false,
        container_in_use: in_use,
        retained: false,
        error: None,
    };
    lines
        .iter()
        .filter_map(|f| match (f[0], f.len()) {
            ("C", 5) => Some(row(
                f[1],
                Kind::DockerContainer,
                parse_size(f[2]),
                parse_created(f[3]).unwrap_or(now_ms),
                f[4] == "running",
            )),
            ("I", 4) => Some(row(
                f[1],
                Kind::DockerImage,
                parse_size(f[2]),
                parse_created(f[3]).unwrap_or(now_ms),
                used_images.contains(&f[1]),
            )),
            ("V", 2) => Some(row(
                f[1],
                Kind::DockerVolume,
                0,
                now_ms,
                mounted.contains(&f[1]),
            )),
            _ => None,
        })
        .collect()
}

pub fn scan(
    host: &Host,
    runner: &dyn Runner,
    now_ms: u64,
    sessions: &[(String, String)],
) -> Result<Vec<Row>, String> {
    let mut known = Vec::new();
    let mut rows = match &host.ssh {
        None => {
            known.extend_from_slice(sessions);
            known.extend(process_sessions(runner, host));
            let cwds: Vec<String> = known.iter().map(|s| s.1.clone()).collect();
            scan_local(host, now_ms, &cwds)?
        }
        Some(_) => {
            let root = host.roots.first().ok_or("no root to scan")?;
            let text = runner.run(host, &remote_scan_script(root))?;
            parse_remote_scan(&host.name, &text)
        }
    };
    for r in rows.iter_mut().filter(|r| r.session.is_none()) {
        r.session = known
            .iter()
            .filter(|(_, cwd)| within(cwd, &r.path))
            .max_by_key(|(_, cwd)| cwd.len())
            .map(|(id, _)| id.clone());
    }
    if let Ok(text) = runner.run(host, &docker_script()) {
        let mounts: Vec<&str> = text
            .lines()
            .filter_map(|l| l.strip_prefix("U\t"))
            .filter_map(|l| l.split_once('\t'))
            .flat_map(|(_, m)| m.split(','))
            .filter(|m| m.starts_with('/'))
            .collect();
        for r in &mut rows {
            if mounts
                .iter()
                .any(|m| within(m, &r.path) || within(&r.path, m))
            {
                r.container_in_use = true;
            }
        }
        rows.extend(parse_docker(&host.name, &text, now_ms));
    }
    Ok(rows)
}

fn within(path: &str, dir: &str) -> bool {
    path == dir || path.starts_with(&format!("{dir}/"))
}

fn process_sessions(runner: &dyn Runner, host: &Host) -> Vec<(String, String)> {
    let text = runner
        .run(host, "lsof -a -d cwd -Fpcn 2>/dev/null; true")
        .unwrap_or_default();
    let (mut pid, mut cmd, mut out) = (String::new(), String::new(), Vec::new());
    for l in text.lines() {
        if let Some(p) = l.strip_prefix('p') {
            pid = p.to_owned();
            cmd.clear();
        } else if let Some(c) = l.strip_prefix('c') {
            cmd = c.to_owned();
        } else if let Some(n) = l.strip_prefix('n') {
            let id = if cmd.is_empty() {
                pid.clone()
            } else {
                format!("{cmd}:{pid}")
            };
            out.push((id, n.to_owned()));
        }
    }
    out
}

fn process_cwds(runner: &dyn Runner, host: &Host) -> Vec<String> {
    process_sessions(runner, host)
        .into_iter()
        .map(|s| s.1)
        .collect()
}

fn docker_name_ok(name: &str) -> bool {
    name.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.-:/@".contains(c))
}

fn remove_local(host: &Host, path: &str) -> Result<(), String> {
    if !plain_path(path) {
        return Err(format!("{path}: not a plain absolute path"));
    }
    let root = host
        .roots
        .iter()
        .map(|r| r.trim_end_matches('/'))
        .find(|r| path.starts_with(&format!("{r}/")))
        .ok_or_else(|| format!("{path}: outside the roots of {}", host.name))?;
    let (parent, _) = path.rsplit_once('/').ok_or("no parent directory")?;
    let real_root = fs::canonicalize(root).map_err(|e| format!("{root}: {e}"))?;
    let real_parent = fs::canonicalize(parent).map_err(|e| format!("{parent}: {e}"))?;
    if !real_parent.starts_with(&real_root) {
        return Err(format!("{path}: its parent resolves outside {root}"));
    }
    let md = fs::symlink_metadata(path).map_err(|e| format!("{path}: {e}"))?;
    let inside_workspace = Path::new(path)
        .components()
        .any(|c| c.as_os_str() == "workspace");
    if inside_workspace {
        let done = if md.is_dir() {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        };
        return done.map_err(|e| format!("{path}: {e}"));
    }
    let mut target = format!("{path}.superseded");
    let mut n = 0;
    while fs::symlink_metadata(&target).is_ok() {
        n += 1;
        target = format!("{path}.superseded.{n}");
    }
    fs::rename(path, &target).map_err(|e| format!("{path}: {e}"))
}

fn remove_remote(host: &Host, runner: &dyn Runner, path: &str) -> Result<(), String> {
    if !plain_path(path) {
        return Err(format!("{path}: not a plain absolute path"));
    }
    let root = host.roots.first().ok_or("no root on this host")?;
    let script = format!(
        "R={}; p={}; case \"$p\" in \"$R\"/?*) ;; *) echo 'outside the root' >&2; exit 3;; esac; \
rel=${{p#\"$R\"/}}; docker run --rm -v \"$R\":/scan alpine rm -rf -- \"/scan/$rel\"",
        root_expr(root),
        quote(path)
    );
    runner.run(host, &script).map(|_| ())
}

pub struct HostRemover<'a> {
    pub hosts: &'a [Host],
    pub runner: &'a dyn Runner,
}

impl Remover for HostRemover<'_> {
    fn remove(&mut self, host: &str, path: &str, kind: Kind) -> Result<(), String> {
        let h = self
            .hosts
            .iter()
            .find(|h| h.name == host)
            .ok_or_else(|| format!("no host {host}"))?;
        let docker = match kind {
            Kind::DockerVolume => Some("docker volume rm"),
            Kind::DockerImage => Some("docker rmi"),
            Kind::DockerContainer => Some("docker rm"),
            _ => None,
        };
        match (docker, &h.ssh) {
            (Some(verb), _) => {
                if !docker_name_ok(path) {
                    return Err(format!("{path}: not a docker name"));
                }
                self.runner
                    .run(h, &format!("{verb} -- {}", quote(path)))
                    .map(|_| ())
            }
            (None, None) => remove_local(h, path),
            (None, Some(_)) => remove_remote(h, self.runner, path),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Moved {
    pub dest: String,
    pub entries: u64,
}

pub fn move_worktree(
    row: &Row,
    local: &Host,
    nas: &Host,
    runner: &dyn Runner,
    remover: &mut dyn Remover,
) -> Result<Moved, String> {
    let target = nas.ssh.as_deref().ok_or("the NAS host has no ssh target")?;
    if row.kind != Kind::Worktree || !plain_path(&row.path) {
        return Err(format!("{}: not a worktree path", row.path));
    }
    let rel = row
        .path
        .rfind("/workspace/")
        .map(|i| &row.path[i + "/workspace/".len()..])
        .filter(|r| !r.is_empty())
        .ok_or_else(|| format!("{}: only worktrees under workspace/ can move", row.path))?;
    let (parent_rel, name) = rel.rsplit_once('/').unwrap_or(("", rel));
    let (source_parent, _) = row.path.rsplit_once('/').ok_or("no parent directory")?;
    if !Path::new(&row.path).is_dir() {
        return Err(format!("{}: not a directory", row.path));
    }
    let (_, newest, source_entries) = walk(Path::new(&row.path));
    if now_ms().saturating_sub(newest) < 24 * 3_600_000 {
        return Err(format!(
            "{}: touched in the last 24 hours, not idle",
            row.path
        ));
    }
    if process_cwds(runner, local)
        .iter()
        .any(|c| within(c, &row.path))
    {
        return Err(format!(
            "{}: a process has it as its working directory",
            row.path
        ));
    }
    let git = |args: &str| {
        runner
            .run(local, &format!("git -C {} {args}", quote(&row.path)))
            .map(|s| s.trim().to_owned())
    };
    let branch = git("rev-parse --abbrev-ref HEAD")?;
    let head = git("rev-parse HEAD")?;
    let common = git("rev-parse --git-common-dir")?;
    let dirty = git("status --porcelain | wc -l")?;
    let dest_dir = if parent_rel.is_empty() {
        "/dest".to_owned()
    } else {
        format!("/dest/{parent_rel}")
    };
    let inner = format!("mkdir -p {d} && tar -x -C {d}", d = quote(&dest_dir));
    let remote = format!(
        "docker run --rm -i -v /volume1/worktrees:/dest alpine sh -c {}",
        quote(&inner)
    );
    runner.run(
        local,
        &format!(
            "tar -C {} -cf - {} | ssh -o BatchMode=yes -- {} {}",
            quote(source_parent),
            quote(name),
            quote(target),
            quote(&remote)
        ),
    )?;
    let counted = runner.run(
        nas,
        &format!(
            "docker run --rm -v /volume1/worktrees:/dest:ro alpine sh -c {}",
            quote(&format!("find {} | wc -l", quote(&format!("/dest/{rel}"))))
        ),
    )?;
    let copied: u64 = counted.trim().parse().map_err(|_| {
        format!(
            "could not read the entry count of the copy: {}",
            counted.trim()
        )
    })?;
    if copied != source_entries {
        return Err(format!(
            "copy has {copied} entries, source has {source_entries}; the source stays"
        ));
    }
    let (_, newest_after, entries_after) = walk(Path::new(&row.path));
    if (newest_after, entries_after) != (newest, source_entries) {
        return Err(format!(
            "{}: changed during the copy; the source stays",
            row.path
        ));
    }
    let manifest = [
        format!("source={}", row.path),
        format!("repo={common}"),
        format!("branch={branch}"),
        format!("head={head}"),
        format!("dirty={}", dirty.trim()),
    ]
    .iter()
    .map(|l| quote(l))
    .collect::<Vec<_>>()
    .join(" ");
    let cat = format!("cat > {}", quote(&format!("/dest/{rel}.manifest")));
    runner.run(
        nas,
        &format!(
            "printf '%s\\n' {manifest} | docker run --rm -i -v /volume1/worktrees:/dest alpine sh -c {}",
            quote(&cat)
        ),
    )?;
    remover
        .remove(&row.host, &row.path, Kind::Worktree)
        .map_err(|e| format!("copied and verified, but removing the source failed: {e}"))?;
    Ok(Moved {
        dest: format!("/volume1/worktrees/{rel}"),
        entries: copied,
    })
}
