use std::fs;
use std::path::Path;
use std::sync::Mutex;

use busfactory_tui::telemetry::{Kind, Remover, Row};
use busfactory_tui::telemetry_host::{
    default_hosts, hosts_from_env, move_worktree, parse_docker, parse_remote_scan, quote, scan,
    scan_local, Host, HostRemover, Runner, Shell,
};

type Answer = Box<dyn Fn(&Host, &str) -> Result<String, String> + Send + Sync>;

struct Fake {
    log: Mutex<Vec<(Option<String>, String)>>,
    answer: Answer,
}

impl Fake {
    fn new(answer: impl Fn(&Host, &str) -> Result<String, String> + Send + Sync + 'static) -> Self {
        Self {
            log: Mutex::new(Vec::new()),
            answer: Box::new(answer),
        }
    }

    fn scripts(&self) -> Vec<String> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .map(|(_, s)| s.clone())
            .collect()
    }
}

impl Runner for Fake {
    fn run(&self, host: &Host, script: &str) -> Result<String, String> {
        self.log
            .lock()
            .unwrap()
            .push((host.ssh.clone(), script.to_owned()));
        (self.answer)(host, script)
    }
}

fn local(root: &Path) -> Host {
    Host {
        name: "mac".into(),
        ssh: None,
        roots: vec![root.to_string_lossy().into_owned()],
    }
}

fn nas() -> Host {
    Host {
        name: "nas".into(),
        ssh: Some("rom@192.168.0.10".into()),
        roots: vec!["~/workspace".into()],
    }
}

fn row(host: &str, path: &str, kind: Kind) -> Row {
    Row {
        host: host.into(),
        path: path.into(),
        kind,
        bytes: 1,
        created_ms: 0,
        touched_ms: 0,
        session: None,
        session_cwd: false,
        container_in_use: false,
        retained: false,
        error: None,
    }
}

struct Calls(Vec<String>);

impl Remover for Calls {
    fn remove(&mut self, _host: &str, path: &str, _kind: Kind) -> Result<(), String> {
        self.0.push(path.to_owned());
        Ok(())
    }
}

#[test]
fn quoting_survives_single_quotes_and_spaces() {
    assert_eq!(quote("a b"), "'a b'");
    assert_eq!(quote("it's"), "'it'\\''s'");
}

#[test]
fn default_hosts_are_the_macbook_and_the_nas() {
    let hosts = default_hosts("/Users/rom");
    assert_eq!(hosts[0].name, "macbook");
    assert_eq!(hosts[0].ssh, None);
    assert_eq!(hosts[0].roots, ["/Users/rom/workspace"]);
    assert_eq!(hosts[1].name, "nas");
    assert_eq!(hosts[1].ssh.as_deref(), Some("rom@192.168.0.10"));
    assert_eq!(hosts[1].roots, ["~/workspace"]);
}

#[test]
fn hosts_from_the_environment_are_ssh_hosts() {
    let hosts = hosts_from_env("mercury=rom@mercury, dock=rom@10.0.0.9");
    assert_eq!(hosts.len(), 2);
    assert_eq!(hosts[0].name, "mercury");
    assert_eq!(hosts[0].ssh.as_deref(), Some("rom@mercury"));
    assert_eq!(hosts[1].roots, ["~/workspace"]);
    assert!(hosts_from_env("").is_empty());
    assert!(hosts_from_env("broken").is_empty());
}

#[test]
fn the_local_scan_lists_children_of_the_roots_and_skips_icloud() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("a/sub")).unwrap();
    fs::write(root.join("a/sub/blob"), vec![0u8; 5000]).unwrap();
    fs::create_dir_all(root.join("wt")).unwrap();
    fs::write(root.join("wt/.git"), "gitdir: x").unwrap();
    fs::write(root.join("f.txt"), "hello").unwrap();
    fs::create_dir_all(root.join("Mobile Documents/x")).unwrap();
    let cwd = root.join("a/sub").to_string_lossy().into_owned();
    let rows = scan_local(&local(root), 1_000_000, &[cwd]).unwrap();
    let find = |n: &str| rows.iter().find(|r| r.path.ends_with(n)).unwrap();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|r| r.host == "mac"));
    assert_eq!(find("/a").kind, Kind::Dir);
    assert!(find("/a").bytes >= 5000);
    assert!(find("/a").session_cwd);
    assert_eq!(find("/wt").kind, Kind::Worktree);
    assert!(!find("/wt").session_cwd);
    assert_eq!(find("/f.txt").kind, Kind::File);
    assert_eq!(find("/f.txt").bytes, 5);
}

#[test]
fn a_missing_root_is_an_error_not_an_empty_list() {
    let dir = tempfile::tempdir().unwrap();
    let host = local(&dir.path().join("nope"));
    assert!(scan_local(&host, 0, &[]).is_err());
}

#[test]
fn the_remote_scan_output_becomes_rows() {
    let text = "ROOT=/home/rom/workspace\nfoo\t2048\t1000\t2000\td\tg\nbar.log\t4\t0\t3000\tf\t-\n";
    let rows = parse_remote_scan("nas", text);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].path, "/home/rom/workspace/foo");
    assert_eq!(rows[0].kind, Kind::Worktree);
    assert_eq!(rows[0].bytes, 2048 * 1024);
    assert_eq!(rows[0].created_ms, 1_000_000);
    assert_eq!(rows[0].touched_ms, 2_000_000);
    assert_eq!(rows[1].kind, Kind::File);
    assert_eq!(rows[1].created_ms, 3_000_000);
    assert_eq!(parse_remote_scan("nas", "garbage\n"), []);
}

#[test]
fn the_docker_listing_becomes_rows_with_in_use_flags() {
    let text = [
        "C\tbuild-1\t0B (virtual 1.2GB)\t2026-12-17 10:00:00 -0700 MST\trunning",
        "C\told-1\t2.5MB (virtual 1GB)\t2026-12-17 10:00:00 -0700 MST\texited",
        "I\talpine:latest\t7.8MB\t2026-12-01 00:00:00 +0000 UTC",
        "I\tbig:1\t2.79GB\t2026-12-01 00:00:00 +0000 UTC",
        "V\tcache",
        "V\tspare",
        "U\talpine:latest\tcache,/foo",
        "",
    ]
    .join("\n");
    let now = 1_797_600_000_000;
    let rows = parse_docker("nas", &text, now);
    let get = |n: &str| rows.iter().find(|r| r.path == n).unwrap();
    assert_eq!(rows.len(), 6);
    assert_eq!(get("build-1").kind, Kind::DockerContainer);
    assert!(get("build-1").container_in_use);
    assert_eq!(get("build-1").created_ms, 1_797_526_800_000);
    assert!(!get("old-1").container_in_use);
    assert_eq!(get("old-1").bytes, 2_500_000);
    assert_eq!(get("alpine:latest").kind, Kind::DockerImage);
    assert!(get("alpine:latest").container_in_use);
    assert!(!get("big:1").container_in_use);
    assert_eq!(get("big:1").bytes, 2_790_000_000);
    assert_eq!(get("cache").kind, Kind::DockerVolume);
    assert!(get("cache").container_in_use);
    assert!(!get("spare").container_in_use);
    assert_eq!(get("spare").touched_ms, now);
}

#[test]
fn a_remote_scan_mounts_one_directory_read_only_in_a_throw_away_container() {
    let fake = Fake::new(|_, script| {
        if script.contains("/scan") {
            Ok("ROOT=/home/rom/workspace\nfoo\t4\t1\t2\td\t-\n".into())
        } else {
            Ok(String::new())
        }
    });
    let rows = scan(&nas(), &fake, 5, &[]).unwrap();
    assert_eq!(rows.len(), 1);
    let scripts = fake.scripts();
    let scan_script = scripts.iter().find(|s| s.contains("/scan")).unwrap();
    assert!(scan_script.contains("docker run --rm"));
    assert!(scan_script.contains(":/scan:ro"));
    assert_eq!(scan_script.matches(" -v ").count(), 1);
    assert!(scan_script.contains("$HOME/workspace"));
    assert!(!scripts.iter().any(|s| s.contains("rm -rf")));
}

#[test]
fn a_failing_remote_scan_says_why() {
    let fake = Fake::new(|_, _| Err("ssh: connection refused".into()));
    assert_eq!(
        scan(&nas(), &fake, 0, &[]).unwrap_err(),
        "ssh: connection refused"
    );
}

#[test]
fn inside_workspace_a_local_removal_deletes_exactly_the_path() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("workspace");
    fs::create_dir_all(ws.join("a/b")).unwrap();
    fs::write(ws.join("a/b/f"), "x").unwrap();
    fs::write(ws.join("keep"), "x").unwrap();
    let hosts = [local(&ws)];
    let fake = Fake::new(|_, _| Ok(String::new()));
    let mut r = HostRemover {
        hosts: &hosts,
        runner: &fake,
    };
    r.remove("mac", ws.join("a").to_str().unwrap(), Kind::Dir)
        .unwrap();
    assert!(!ws.join("a").exists());
    assert!(ws.join("keep").exists());
    assert!(fake.scripts().is_empty());
}

#[test]
fn outside_workspace_a_local_removal_renames_to_superseded() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    fs::create_dir_all(data.join("a")).unwrap();
    fs::write(data.join("a/f"), "x").unwrap();
    fs::create_dir_all(data.join("a.superseded")).unwrap();
    let hosts = [local(&data)];
    let fake = Fake::new(|_, _| Ok(String::new()));
    let mut r = HostRemover {
        hosts: &hosts,
        runner: &fake,
    };
    r.remove("mac", data.join("a").to_str().unwrap(), Kind::Dir)
        .unwrap();
    assert!(!data.join("a").exists());
    assert!(data.join("a.superseded").exists());
    assert!(data.join("a.superseded.1/f").exists());
}

#[test]
fn a_local_removal_refuses_paths_outside_the_roots_and_dotdot() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("workspace");
    fs::create_dir_all(&ws).unwrap();
    let outside = dir.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    let hosts = [local(&ws)];
    let fake = Fake::new(|_, _| Ok(String::new()));
    let mut r = HostRemover {
        hosts: &hosts,
        runner: &fake,
    };
    assert!(r
        .remove("mac", outside.to_str().unwrap(), Kind::Dir)
        .is_err());
    let sneaky = format!("{}/../outside", ws.display());
    assert!(r.remove("mac", &sneaky, Kind::Dir).is_err());
    assert!(r.remove("mac", ws.to_str().unwrap(), Kind::Dir).is_err());
    assert!(r.remove("ghost", "/x", Kind::Dir).is_err());
    assert!(outside.exists() && ws.exists());
}

#[cfg(unix)]
#[test]
fn a_symlink_is_removed_without_touching_its_target() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("workspace");
    let target = dir.path().join("target");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("precious"), "x").unwrap();
    std::os::unix::fs::symlink(&target, ws.join("link")).unwrap();
    let hosts = [local(&ws)];
    let fake = Fake::new(|_, _| Ok(String::new()));
    let mut r = HostRemover {
        hosts: &hosts,
        runner: &fake,
    };
    r.remove("mac", ws.join("link").to_str().unwrap(), Kind::Dir)
        .unwrap();
    assert!(!ws.join("link").exists());
    assert!(target.join("precious").exists());
}

#[test]
fn a_remote_removal_runs_in_one_container_with_one_mount() {
    let hosts = [nas()];
    let fake = Fake::new(|_, _| Ok(String::new()));
    let mut r = HostRemover {
        hosts: &hosts,
        runner: &fake,
    };
    r.remove("nas", "/home/rom/workspace/scratch/job 1", Kind::Dir)
        .unwrap();
    let scripts = fake.scripts();
    assert_eq!(scripts.len(), 1);
    let s = &scripts[0];
    assert!(s.contains("docker run --rm"));
    assert_eq!(s.matches(" -v ").count(), 1);
    assert!(s.contains("$HOME/workspace"));
    assert!(s.contains("rm -rf -- "));
    assert!(s.contains("'/home/rom/workspace/scratch/job 1'"));
    assert!(!s.contains("rm -rf *"));
}

#[test]
fn a_remote_removal_refuses_dotdot_relative_and_the_root_itself() {
    let hosts = [nas()];
    let fake = Fake::new(|_, _| Ok(String::new()));
    let mut r = HostRemover {
        hosts: &hosts,
        runner: &fake,
    };
    assert!(r
        .remove("nas", "/home/rom/workspace/../etc", Kind::Dir)
        .is_err());
    assert!(r.remove("nas", "relative/x", Kind::Dir).is_err());
    assert!(r.remove("nas", "/", Kind::Dir).is_err());
    assert!(fake.scripts().is_empty());
}

#[test]
fn docker_things_go_through_the_docker_cli_with_checked_names() {
    let hosts = [nas()];
    let fake = Fake::new(|_, _| Ok(String::new()));
    let mut r = HostRemover {
        hosts: &hosts,
        runner: &fake,
    };
    r.remove("nas", "cache", Kind::DockerVolume).unwrap();
    r.remove("nas", "alpine:latest", Kind::DockerImage).unwrap();
    r.remove("nas", "build-1", Kind::DockerContainer).unwrap();
    let s = fake.scripts();
    assert_eq!(s[0], "docker volume rm -- 'cache'");
    assert_eq!(s[1], "docker rmi -- 'alpine:latest'");
    assert_eq!(s[2], "docker rm -- 'build-1'");
    assert!(r.remove("nas", "x; rm -rf /", Kind::DockerVolume).is_err());
    assert!(r.remove("nas", "--all", Kind::DockerVolume).is_err());
    assert_eq!(fake.scripts().len(), 3);
}

#[test]
fn a_failed_remote_command_is_the_error_of_the_row() {
    let hosts = [nas()];
    let fake = Fake::new(|_, _| Err("volume in use".into()));
    let mut r = HostRemover {
        hosts: &hosts,
        runner: &fake,
    };
    assert_eq!(
        r.remove("nas", "cache", Kind::DockerVolume),
        Err("volume in use".into())
    );
}

fn age(path: &Path) {
    let when = std::time::SystemTime::now() - std::time::Duration::from_secs(48 * 3600);
    if fs::symlink_metadata(path).unwrap().is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            age(&entry.unwrap().path());
        }
    }
    fs::File::open(path).unwrap().set_modified(when).unwrap();
}

fn worktree(dir: &Path) -> (String, std::path::PathBuf) {
    let wt = dir.join("workspace/pv-wt/zo-1");
    fs::create_dir_all(wt.join("src")).unwrap();
    fs::write(wt.join(".git"), "gitdir: /x").unwrap();
    fs::write(wt.join("src/a.rs"), "x").unwrap();
    fs::write(wt.join("b"), "x").unwrap();
    age(&wt);
    (wt.to_string_lossy().into_owned(), wt)
}

fn mover(count: &'static str) -> Fake {
    Fake::new(move |host, script| {
        if host.ssh.is_none() {
            if script.contains("--abbrev-ref") {
                return Ok("feature/x\n".into());
            }
            if script.contains("--git-common-dir") {
                return Ok("/repos/busfactory/.git\n".into());
            }
            if script.contains("status --porcelain") {
                return Ok("  3\n".into());
            }
            if script.contains("rev-parse HEAD") {
                return Ok("abc123\n".into());
            }
            return Ok(String::new());
        }
        if script.contains("find ") {
            return Ok(format!("{count}\n"));
        }
        Ok(String::new())
    })
}

#[test]
fn an_idle_worktree_is_copied_verified_and_only_then_removed() {
    let dir = tempfile::tempdir().unwrap();
    let (path, wt) = worktree(dir.path());
    let fake = mover("5");
    let mut calls = Calls(Vec::new());
    let moved = move_worktree(
        &row("mac", &path, Kind::Worktree),
        &local(&dir.path().join("workspace")),
        &nas(),
        &fake,
        &mut calls,
    )
    .unwrap();
    assert_eq!(moved.dest, "/volume1/worktrees/pv-wt/zo-1");
    assert_eq!(moved.entries, 5);
    assert_eq!(calls.0, std::slice::from_ref(&path));
    let scripts = fake.scripts();
    let transfer = scripts
        .iter()
        .position(|s| s.contains("tar -C") && s.contains("tar -x"))
        .unwrap();
    let verify = scripts.iter().position(|s| s.contains("find ")).unwrap();
    let manifest = scripts
        .iter()
        .position(|s| s.contains(".manifest"))
        .unwrap();
    assert!(transfer < verify && verify < manifest);
    let t = &scripts[transfer];
    assert!(t.contains("docker run --rm -i -v /volume1/worktrees:/dest"));
    assert_eq!(t.matches(" -v ").count(), 1);
    let m = &scripts[manifest];
    assert!(
        m.contains("feature/x") && m.contains("abc123") && m.contains("/repos/busfactory/.git")
    );
    assert!(m.contains("dirty=3"));
    assert!(wt.exists());
}

#[test]
fn a_count_mismatch_keeps_the_local_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let (path, wt) = worktree(dir.path());
    let fake = mover("4");
    let mut calls = Calls(Vec::new());
    let err = move_worktree(
        &row("mac", &path, Kind::Worktree),
        &local(&dir.path().join("workspace")),
        &nas(),
        &fake,
        &mut calls,
    )
    .unwrap_err();
    assert!(err.contains("5") && err.contains("4"));
    assert!(calls.0.is_empty());
    assert!(wt.exists());
}

#[test]
fn only_worktrees_under_workspace_can_move() {
    let dir = tempfile::tempdir().unwrap();
    let fake = mover("1");
    let mut calls = Calls(Vec::new());
    let elsewhere = dir.path().join("elsewhere/wt");
    fs::create_dir_all(&elsewhere).unwrap();
    let host = local(dir.path());
    assert!(move_worktree(
        &row("mac", elsewhere.to_str().unwrap(), Kind::Worktree),
        &host,
        &nas(),
        &fake,
        &mut calls
    )
    .is_err());
    let (path, _) = worktree(dir.path());
    assert!(move_worktree(
        &row("mac", &path, Kind::Dir),
        &host,
        &nas(),
        &fake,
        &mut calls
    )
    .is_err());
    assert!(fake.scripts().is_empty());
    assert!(calls.0.is_empty());
}

#[test]
fn the_shell_runner_returns_stdout_and_turns_a_failure_into_its_stderr() {
    let host = Host {
        name: "mac".into(),
        ssh: None,
        roots: Vec::new(),
    };
    assert_eq!(Shell.run(&host, "printf hi").unwrap(), "hi");
    assert_eq!(
        Shell.run(&host, "echo nope >&2; exit 3").unwrap_err(),
        "nope"
    );
    assert_eq!(Shell.run(&host, "exit 4").unwrap_err(), "exit 4");
}
