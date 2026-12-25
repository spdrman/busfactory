use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use busfactory_tui::telemetry::{Kind, Remover, Row, Telemetry};
use busfactory_tui::telemetry_host::{move_worktree, now_ms, scan, Host, HostRemover, Runner};
use busfactory_tui::telemetry_screen::{spawn, Effect, Update};

type Answer = Box<dyn Fn(&Host, &str) -> Result<String, String> + Send + Sync>;

struct Fake {
    log: Mutex<Vec<String>>,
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
        self.log.lock().unwrap().clone()
    }
}

impl Runner for Fake {
    fn run(&self, host: &Host, script: &str) -> Result<String, String> {
        self.log.lock().unwrap().push(script.to_owned());
        (self.answer)(host, script)
    }
}

struct Calls(Vec<String>);

impl Remover for Calls {
    fn remove(&mut self, _host: &str, path: &str, _kind: Kind) -> Result<(), String> {
        self.0.push(path.to_owned());
        Ok(())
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

fn age(path: &Path, hours: u64) {
    let when = SystemTime::now() - Duration::from_secs(hours * 3600);
    if fs::symlink_metadata(path).unwrap().is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            age(&entry.unwrap().path(), hours);
        }
    }
    fs::File::open(path).unwrap().set_modified(when).unwrap();
}

fn idle_worktree(dir: &Path) -> (String, std::path::PathBuf) {
    let wt = dir.join("workspace/pv-wt/zo-1");
    fs::create_dir_all(wt.join("src")).unwrap();
    fs::write(wt.join(".git"), "gitdir: /x").unwrap();
    fs::write(wt.join("src/a.rs"), "x").unwrap();
    fs::write(wt.join("b"), "x").unwrap();
    age(&wt, 48);
    (wt.to_string_lossy().into_owned(), wt)
}

#[test]
fn a_local_removal_refuses_the_root_written_with_a_trailing_slash_or_dot() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("workspace");
    fs::create_dir_all(ws.join("a")).unwrap();
    fs::write(ws.join("a/f"), "x").unwrap();
    let hosts = [local(&ws)];
    let fake = Fake::new(|_, _| Ok(String::new()));
    let mut r = HostRemover {
        hosts: &hosts,
        runner: &fake,
    };
    let base = ws.to_string_lossy().into_owned();
    for path in [
        format!("{base}/"),
        format!("{base}/."),
        format!("{base}/./"),
        format!("{base}//a"),
    ] {
        assert!(
            r.remove("mac", &path, Kind::Dir).is_err(),
            "{path} was accepted"
        );
        assert!(ws.join("a/f").exists(), "{path} removed the workspace");
    }
}

#[cfg(unix)]
#[test]
fn a_local_removal_does_not_follow_a_symlinked_parent_out_of_the_root() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("workspace");
    let outside = dir.path().join("outside");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(outside.join("x")).unwrap();
    fs::write(outside.join("x/precious"), "x").unwrap();
    std::os::unix::fs::symlink(&outside, ws.join("link")).unwrap();
    let hosts = [local(&ws)];
    let fake = Fake::new(|_, _| Ok(String::new()));
    let mut r = HostRemover {
        hosts: &hosts,
        runner: &fake,
    };
    let through = ws.join("link/x").to_string_lossy().into_owned();
    assert!(r.remove("mac", &through, Kind::Dir).is_err());
    assert!(outside.join("x/precious").exists());
}

#[test]
fn a_remote_removal_refuses_empty_and_dot_components() {
    let hosts = [nas()];
    let fake = Fake::new(|_, _| Ok(String::new()));
    let mut r = HostRemover {
        hosts: &hosts,
        runner: &fake,
    };
    for path in [
        "/home/rom/workspace//",
        "/home/rom/workspace/.",
        "/home/rom/workspace/./",
        "/home/rom/workspace/x/",
        "/home/rom/workspace//x",
    ] {
        assert!(
            r.remove("nas", path, Kind::Dir).is_err(),
            "{path} was accepted"
        );
    }
    assert!(fake.scripts().is_empty());
}

#[test]
fn the_dry_run_never_plans_a_path_that_names_a_root() {
    let mut t = Telemetry::default();
    t.scan(vec![
        row("mac", "/Users/rom/workspace/", Kind::Dir),
        row("mac", "/Users/rom/workspace/.", Kind::Dir),
        row("nas", "/home/rom/workspace//", Kind::Dir),
    ]);
    assert_eq!(t.dry_run(u64::MAX / 4, true), []);
}

#[test]
fn the_worktree_move_quotes_the_ssh_target_for_the_local_shell() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = idle_worktree(dir.path());
    let fake = Fake::new(|_, script| {
        Ok(if script.contains("find ") {
            "5\n".into()
        } else {
            String::new()
        })
    });
    let nas = Host {
        ssh: Some("rom@nas;touch pwned".into()),
        ..nas()
    };
    let mut calls = Calls(Vec::new());
    move_worktree(
        &row("mac", &path, Kind::Worktree),
        &local(&dir.path().join("workspace")),
        &nas,
        &fake,
        &mut calls,
    )
    .unwrap();
    let scripts = fake.scripts();
    let transfer = scripts.iter().find(|s| s.contains("tar -C")).unwrap();
    assert!(
        transfer.contains("ssh -o BatchMode=yes -- 'rom@nas;touch pwned' "),
        "{transfer}"
    );
}

#[test]
fn a_worktree_touched_in_the_last_24_hours_does_not_move() {
    let dir = tempfile::tempdir().unwrap();
    let (path, wt) = idle_worktree(dir.path());
    fs::write(wt.join("src/fresh.rs"), "x").unwrap();
    let fake = Fake::new(|_, script| {
        Ok(if script.contains("find ") {
            "6\n".into()
        } else {
            String::new()
        })
    });
    let mut calls = Calls(Vec::new());
    let err = move_worktree(
        &row("mac", &path, Kind::Worktree),
        &local(&dir.path().join("workspace")),
        &nas(),
        &fake,
        &mut calls,
    )
    .unwrap_err();
    assert!(err.contains("24 hours"), "{err}");
    assert!(!fake.scripts().iter().any(|s| s.contains("tar ")));
    assert!(calls.0.is_empty());
}

#[test]
fn a_worktree_that_a_process_has_as_its_cwd_does_not_move() {
    let dir = tempfile::tempdir().unwrap();
    let (path, _) = idle_worktree(dir.path());
    let cwd = format!("p42\nn{path}/src\n");
    let fake = Fake::new(move |_, script| {
        Ok(if script.contains("lsof") {
            cwd.clone()
        } else if script.contains("find ") {
            "5\n".into()
        } else {
            String::new()
        })
    });
    let mut calls = Calls(Vec::new());
    let err = move_worktree(
        &row("mac", &path, Kind::Worktree),
        &local(&dir.path().join("workspace")),
        &nas(),
        &fake,
        &mut calls,
    )
    .unwrap_err();
    assert!(err.contains("working directory"), "{err}");
    assert!(!fake.scripts().iter().any(|s| s.contains("tar ")));
    assert!(calls.0.is_empty());
}

#[test]
fn a_worktree_that_changed_during_the_copy_stays() {
    let dir = tempfile::tempdir().unwrap();
    let (path, wt) = idle_worktree(dir.path());
    let fake = Fake::new(move |_, script| {
        if script.contains("tar -C") {
            fs::write(wt.join("written-during-copy"), "x").unwrap();
        }
        Ok(if script.contains("find ") {
            "5\n".into()
        } else {
            String::new()
        })
    });
    let mut calls = Calls(Vec::new());
    let err = move_worktree(
        &row("mac", &path, Kind::Worktree),
        &local(&dir.path().join("workspace")),
        &nas(),
        &fake,
        &mut calls,
    )
    .unwrap_err();
    assert!(err.contains("source stays"), "{err}");
    assert!(calls.0.is_empty());
    assert!(!fake.scripts().iter().any(|s| s.contains(".manifest")));
}

#[test]
fn a_local_scan_flags_a_dir_that_a_process_has_as_its_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("workspace");
    fs::create_dir_all(ws.join("a/sub")).unwrap();
    fs::create_dir_all(ws.join("b")).unwrap();
    let answer = format!("p7\nn{}\n", ws.join("a/sub").display());
    let fake = Fake::new(move |_, script| {
        Ok(if script.contains("lsof") {
            answer.clone()
        } else {
            String::new()
        })
    });
    let rows = scan(&local(&ws), &fake, 0, &[]).unwrap();
    let find = |n: &str| rows.iter().find(|r| r.path.ends_with(n)).unwrap();
    assert!(find("/a").session_cwd);
    assert!(!find("/b").session_cwd);
}

#[test]
fn a_scan_flags_a_path_that_a_running_container_bind_mounts() {
    let fake = Fake::new(|_, script| {
        Ok(if script.contains("/scan") {
            "ROOT=/home/rom/workspace\nfoo\t4\t1\t2\td\t-\nbar\t4\t1\t2\td\t-\n".into()
        } else if script.contains("docker ps") {
            "U\talpine:3.20\t/home/rom/workspace/foo/job,cache\n".into()
        } else {
            String::new()
        })
    });
    let rows = scan(&nas(), &fake, 5, &[]).unwrap();
    let find = |n: &str| rows.iter().find(|r| r.path == n).unwrap();
    assert!(find("/home/rom/workspace/foo").container_in_use);
    assert!(!find("/home/rom/workspace/bar").container_in_use);
    let listing = fake
        .scripts()
        .into_iter()
        .find(|s| s.contains("docker ps --"))
        .unwrap();
    assert!(listing.contains("--no-trunc"), "{listing}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_remote_scan_dates_a_dir_by_the_newest_thing_inside_it() {
    struct Here(std::path::PathBuf, std::path::PathBuf);
    impl Runner for Here {
        fn run(&self, _host: &Host, script: &str) -> Result<String, String> {
            let path = format!(
                "{}:{}",
                self.1.display(),
                std::env::var("PATH").unwrap_or_default()
            );
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(script)
                .env("HOME", &self.0)
                .env("PATH", path)
                .output()
                .map_err(|e| e.to_string())?;
            if out.status.success() {
                Ok(String::from_utf8_lossy(&out.stdout).into_owned())
            } else {
                Err(String::from_utf8_lossy(&out.stderr).into_owned())
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let ws = home.join("workspace");
    fs::create_dir_all(ws.join("deep/a/b")).unwrap();
    fs::write(ws.join("deep/a/b/old"), "x").unwrap();
    fs::write(ws.join("deep/a/b/fresh"), "x").unwrap();
    age(&ws.join("deep"), 48);
    fs::File::open(ws.join("deep/a/b/fresh"))
        .unwrap()
        .set_modified(SystemTime::now())
        .unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let shim = "#!/bin/sh\n[ \"$1\" = run ] || exit 0\nfor a; do case $a in *:/scan:ro) src=${a%:/scan:ro};; esac; last=$a; done\nexec sh -c \"$(printf '%s' \"$last\" | sed \"s#/scan#$src#g\")\"\n";
    fs::write(bin.join("docker"), shim).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(bin.join("docker"), fs::Permissions::from_mode(0o755)).unwrap();
    let host = Host {
        name: "nas".into(),
        ssh: Some("unused".into()),
        roots: vec!["~/workspace".into()],
    };
    let rows = scan(&host, &Here(home.clone(), bin), now_ms(), &[]).unwrap();
    let deep = rows
        .iter()
        .find(|r| r.path.ends_with("/deep"))
        .expect("the deep dir is listed");
    assert!(
        now_ms().saturating_sub(deep.touched_ms) < 3_600_000,
        "touched {} ms ago",
        now_ms() - deep.touched_ms
    );
}

struct Quiet;

impl Runner for Quiet {
    fn run(&self, _host: &Host, _script: &str) -> Result<String, String> {
        Ok(String::new())
    }
}

#[tokio::test]
async fn the_delete_pass_looks_at_the_disk_again_before_it_removes() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("workspace");
    fs::create_dir_all(ws.join("active")).unwrap();
    fs::write(ws.join("active/just-written"), "x").unwrap();
    let path = ws.join("active").to_string_lossy().into_owned();
    let host = Host {
        name: "mac".into(),
        ssh: None,
        roots: vec![ws.to_string_lossy().into_owned()],
    };
    let mut t = Telemetry::default();
    t.scan(vec![row("mac", &path, Kind::Dir)]);
    let plan = t.dry_run(now_ms(), false);
    assert_eq!(plan.len(), 1);
    let mut link = spawn(vec![host], Arc::new(Quiet), Vec::new());
    link.send(Effect::Delete {
        snapshot: Box::new(t),
        plan,
        include_in_flight: false,
    });
    let update = tokio::time::timeout(Duration::from_secs(10), link.updates.recv())
        .await
        .unwrap()
        .unwrap();
    let Update::Deleted(after) = update else {
        panic!("expected a pass");
    };
    assert!(ws.join("active/just-written").exists());
    assert!(after.log.is_empty());
    assert!(after.rows.iter().any(|r| r.path == path));
}
