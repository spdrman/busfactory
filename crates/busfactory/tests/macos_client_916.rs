#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tempfile::TempDir;

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
const VERSION: &str = "0.4.4-rc3";
const HEAD_SHA: &str = "abc123def4560000000000000000000000000000";
const OTHER_SHA: &str = "ffffffffffffffffffffffffffffffffffffffff";

fn tool(dir: &Path, name: &str, body: &str) {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Bench {
    root: TempDir,
}

impl Bench {
    fn new(cargo_body: &str) -> Self {
        let root = TempDir::new().unwrap();
        let bin = root.path().join("bin");
        let log = root.path().join("log");
        let grand = root.path().join("grand");
        fs::write(root.path().join("free"), "40").unwrap();
        fs::write(
            root.path().join("Cargo.toml"),
            format!("[workspace.package]\nversion = \"{VERSION}\"\n"),
        )
        .unwrap();
        tool(
            &bin,
            "cargo",
            &cargo_body
                .replace("{LOG}", &log.display().to_string())
                .replace("{GRAND}", &grand.display().to_string()),
        );
        tool(
            &bin,
            "nice",
            &format!(
                "echo \"nice $*\" >> {log}\nshift 2\nexec \"$@\"\n",
                log = log.display()
            ),
        );
        tool(&bin, "codesign", "exit 0\n");
        tool(&bin, "shasum", "shift 2\nexec sha256sum \"$@\"\n");
        tool(
            &bin,
            "git",
            &format!(
                "echo \"git $*\" >> {gitlog}\ncase \"$*\" in\n  *ls-remote*) [ -e {offline} ] && exit 128; [ -e {remote} ] && cat {remote}; exit 0 ;;\n  *describe*) [ -e {headtag} ] && cat {headtag} && exit 0; exit 128 ;;\n  *--verify*) [ -e {tag} ] && cat {tag} && exit 0; exit 1 ;;\n  *--short*) [ -e {nogit} ] && exit 1; echo abc123def456 ;;\n  *) echo {head} ;;\nesac\n",
                gitlog = root.path().join("gitlog").display(),
                headtag = root.path().join("headtag").display(),
                head = HEAD_SHA,
                offline = root.path().join("offline").display(),
                remote = root.path().join("remote-tag").display(),
                tag = root.path().join("tag").display(),
                nogit = root.path().join("nogit").display()
            ),
        );
        Self { root }
    }

    fn building() -> Self {
        Self::new(
            "echo \"cargo $* commit=$BUSFACTORY_COMMIT tag=$BUSFACTORY_TAG target=$CARGO_TARGET_DIR home=$CARGO_HOME tmp=$TMPDIR\" >> {LOG}\nmkdir -p \"$CARGO_TARGET_DIR/release\"\nprintf '#!/bin/sh\\necho \"busfactory 0.4.2 (tag $BUSFACTORY_TAG, commit abc123def456)\"\\n' > \"$CARGO_TARGET_DIR/release/busfactory\"\nchmod 755 \"$CARGO_TARGET_DIR/release/busfactory\"\n",
        )
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn command(&self, args: &[&str], env: &[(&str, &str)]) -> Command {
        let mut command = Command::new("bash");
        command
            .arg(format!("{ROOT}/tools/macos-client.sh"))
            .args(args)
            .env_clear()
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.path("bin").display()),
            )
            .env("BUSFACTORY_MAC_LOCK", self.path("lock"))
            .env("BUSFACTORY_MANIFEST", self.path("Cargo.toml"))
            .env("BUSFACTORY_MAC_WRITE_ROOTS", self.root.path())
            .env("CARGO_TARGET_DIR", self.path("target"))
            .env("CARGO_HOME", self.path("cargo-home"))
            .env("BUSFACTORY_MAC_FREE_PERCENT_FILE", self.path("free"))
            .env("BUSFACTORY_MAC_WATCH_SECONDS", "1");
        for (key, value) in env {
            command.env(key, value);
        }
        command
    }

    fn run_args(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        self.command(args, env).output().unwrap()
    }

    fn run(&self, env: &[(&str, &str)]) -> Output {
        let out = self.path("out");
        self.run_args(&[out.to_str().unwrap(), VERSION], env)
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path("log")).unwrap_or_default()
    }

    fn grandchild(&self) -> u32 {
        fs::read_to_string(self.path("grand"))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }
}

fn staged(bench: &Bench) -> bool {
    fs::read_dir(bench.path("out")).is_ok_and(|dir| {
        dir.flatten().any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("busfactory-macos-")
        })
    })
}

fn said(out: &Output) -> String {
    format!(
        "status {:?}\n{}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn gone(pid: u32) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Err(_) => true,
        Ok(stat) => stat
            .rsplit(')')
            .next()
            .unwrap()
            .trim_start()
            .starts_with('Z'),
    }
}

const TREE: &str = "echo \"cargo $*\" >> {LOG}\nsh -c 'echo $$ > {GRAND}; exec sleep 60' >/dev/null 2>&1 &\necho 9 > \"$BUSFACTORY_MAC_FREE_PERCENT_FILE\"\nwait\n";

#[test]
fn the_script_exists_and_is_executable_916() {
    let script = format!("{ROOT}/tools/macos-client.sh");
    let meta = fs::metadata(&script).unwrap_or_else(|_| panic!("{script} does not exist"));
    assert_eq!(meta.permissions().mode() & 0o111, 0o111);
}

#[test]
fn it_does_not_start_cargo_under_15_percent_free_916() {
    for value in ["14", "0", "plenty", ""] {
        let bench = Bench::building();
        fs::write(bench.path("free"), value).unwrap();
        let out = bench.run(&[]);
        assert_eq!(out.status.code(), Some(3), "{value:?}: {}", said(&out));
        assert!(said(&out).contains("15"), "{}", said(&out));
        assert_eq!(bench.log(), "", "{value:?}");
        assert!(!bench.path("out").exists());
    }
}

#[test]
fn it_starts_cargo_at_exactly_15_percent_free_916() {
    let bench = Bench::building();
    fs::write(bench.path("free"), "15").unwrap();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
}

#[test]
fn it_runs_the_one_capped_release_build_and_stamps_commit_and_tag_916() {
    let bench = Bench::building();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    let log = bench.log();
    assert!(
        log.contains("nice -n 10 cargo build --release --locked -j 2 -p busfactory"),
        "{log}"
    );
    assert!(log.contains("commit=abc123def456"), "{log}");
    assert!(log.contains("tag=v0.4.4-rc3"), "{log}");
    assert_eq!(
        log.lines().filter(|l| l.starts_with("cargo build")).count(),
        1,
        "{log}"
    );
}

#[test]
fn the_version_can_come_from_the_environment_916() {
    let bench = Bench::building();
    let out = bench.path("out");
    fs::write(
        bench.path("Cargo.toml"),
        "[workspace.package]\nversion = \"0.4.4-rc7\"\n",
    )
    .unwrap();
    let result = bench.run_args(&[out.to_str().unwrap()], &[("BUSFACTORY_RC", "0.4.4-rc7")]);
    assert_eq!(result.status.code(), Some(0), "{}", said(&result));
    assert!(bench.log().contains("tag=v0.4.4-rc7"), "{}", bench.log());
}

#[test]
fn it_refuses_a_missing_or_malformed_version_916() {
    for args in [vec![], vec!["x", "four"], vec!["x", "v0.4.4"]] {
        let bench = Bench::building();
        let out_dir = bench.path("out");
        let mut full = vec![out_dir.to_str().unwrap()];
        full.extend(args.iter().skip(1).copied());
        let out = bench.run_args(&full, &[]);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", said(&out));
        assert_eq!(bench.log(), "", "{args:?}");
    }
}

#[test]
fn it_refuses_a_version_that_already_exists_as_a_tag_916() {
    let bench = Bench::building();
    fs::write(bench.path("tag"), OTHER_SHA).unwrap();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(7), "{}", said(&out));
    assert!(said(&out).contains("v0.4.4-rc3"), "{}", said(&out));
    assert_eq!(bench.log(), "");
    assert!(!bench.path("out").exists());
}

#[test]
fn it_stages_the_binary_with_its_hash_and_prints_version_and_commit_916() {
    let bench = Bench::building();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    let dir = bench.path("out/busfactory-macos-0.4.4-rc3-abc123def456");
    let built = dir.join("busfactory");
    assert_eq!(
        fs::metadata(&built).unwrap().permissions().mode() & 0o777,
        0o755
    );
    let sum = format!("{:x}", Sha256::digest(fs::read(&built).unwrap()));
    assert_eq!(
        fs::read_to_string(dir.join("busfactory.sha256")).unwrap(),
        format!("{sum}  busfactory\n")
    );
    let mut names: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["busfactory", "busfactory.sha256"]);
    let text = said(&out);
    assert!(text.contains("0.4.4-rc3"), "{text}");
    assert!(text.contains("abc123def456"), "{text}");
    assert!(text.contains("install it yourself"), "{text}");
}

#[test]
fn a_failed_build_stages_nothing_916() {
    let bench = Bench::new("exit 101\n");
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(101), "{}", said(&out));
    assert!(!staged(&bench));
}

#[test]
fn it_stops_on_a_failed_git_instead_of_building_unstamped_916() {
    let bench = Bench::building();
    fs::write(bench.path("nogit"), "").unwrap();
    let out = bench.run(&[]);
    assert_ne!(out.status.code(), Some(0), "{}", said(&out));
    assert_eq!(bench.log(), "");
    assert!(!bench.path("out").exists());
}

#[test]
fn low_memory_stops_cargo_and_everything_below_it_916() {
    let bench = Bench::new(TREE);
    let started = Instant::now();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(4), "{}", said(&out));
    assert!(started.elapsed().as_secs() < 20, "{}", said(&out));
    assert!(said(&out).contains("retry with -j 1"), "{}", said(&out));
    assert!(gone(bench.grandchild()), "a process below cargo survived");
    assert!(!staged(&bench));
}

#[test]
fn low_memory_kills_what_ignores_the_first_signal_916() {
    let bench = Bench::new(
        "echo \"cargo $*\" >> {LOG}\nsh -c 'trap \"\" TERM; echo $$ > {GRAND}; while :; do sleep 1; done' >/dev/null 2>&1 &\necho 9 > \"$BUSFACTORY_MAC_FREE_PERCENT_FILE\"\nwait\n",
    );
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(4), "{}", said(&out));
    assert!(
        gone(bench.grandchild()),
        "a process that ignores TERM survived"
    );
}

#[test]
fn a_terminated_script_takes_the_whole_build_and_its_lock_with_it_916() {
    let bench = Bench::new(
        "echo \"cargo $*\" >> {LOG}\nsh -c 'echo $$ > {GRAND}; exec sleep 60' >/dev/null 2>&1 &\nwait\n",
    );
    let out_dir = bench.path("out");
    let mut child = bench
        .command(
            &[out_dir.to_str().unwrap(), VERSION],
            &[("BUSFACTORY_MAC_WATCH_SECONDS", "30")],
        )
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !bench.path("grand").exists() {
        assert!(Instant::now() < deadline, "cargo never started");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap()
        .success());
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(143));
    assert!(gone(bench.grandchild()), "the build outlived the script");
    assert!(!bench.path("lock").exists());
}

#[test]
fn cargo_does_not_start_with_the_interrupt_signal_ignored_916() {
    let bench = Bench::new("echo \"cargo $*\" >> {LOG}\ngrep SigIgn /proc/$$/status >> {LOG}\n");
    let out = bench.run(&[]);
    assert!(out.status.code().is_some(), "{}", said(&out));
    let log = bench.log();
    let mask = log
        .lines()
        .find_map(|l| l.strip_prefix("SigIgn:"))
        .map(|m| u64::from_str_radix(m.trim(), 16).unwrap())
        .unwrap_or_else(|| panic!("{log}"));
    assert_eq!(mask & 0b10, 0, "SIGINT is ignored in the build: {log}");
}

#[test]
fn a_second_build_is_refused_while_the_first_holds_the_lock_916() {
    let bench = Bench::building();
    let lock = bench.path("lock");
    fs::create_dir_all(&lock).unwrap();
    fs::write(lock.join("pid"), std::process::id().to_string()).unwrap();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(6), "{}", said(&out));
    assert!(said(&out).contains("another build"), "{}", said(&out));
    assert_eq!(bench.log(), "");
    assert!(lock.exists());
}

#[test]
fn a_lock_left_by_a_dead_build_is_taken_over_and_released_916() {
    let bench = Bench::building();
    let lock = bench.path("lock");
    fs::create_dir_all(&lock).unwrap();
    fs::write(lock.join("pid"), "4194301").unwrap();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    assert!(!lock.exists());
}

#[test]
fn it_releases_the_lock_after_a_failed_build_916() {
    let bench = Bench::new("exit 101\n");
    bench.run(&[]);
    assert!(!bench.path("lock").exists());
}

#[test]
fn it_writes_only_under_the_allowed_roots_916() {
    let other = TempDir::new().unwrap();
    let elsewhere = other.path().join("x");
    let elsewhere = elsewhere.to_str().unwrap();
    let cases: Vec<(&str, Vec<(&str, &str)>)> = vec![
        ("out", vec![]),
        ("target", vec![("CARGO_TARGET_DIR", elsewhere)]),
        ("home", vec![("CARGO_HOME", elsewhere)]),
        ("lock", vec![("BUSFACTORY_MAC_LOCK", elsewhere)]),
    ];
    for (name, env) in cases {
        let bench = Bench::building();
        let mut env = env;
        let out_dir = if name == "out" {
            elsewhere.to_owned()
        } else {
            bench.path("out").display().to_string()
        };
        let roots = bench.path("").display().to_string();
        env.push(("BUSFACTORY_MAC_WRITE_ROOTS", roots.as_str()));
        let out = bench.run_args(&[out_dir.as_str(), VERSION], &env);
        assert_eq!(out.status.code(), Some(2), "{name}: {}", said(&out));
        if name == "home" {
            assert!(said(&out).contains("unset"), "{}", said(&out));
        }
        assert_eq!(bench.log(), "", "{name}");
    }
}

#[test]
fn it_refuses_a_path_that_climbs_out_of_an_allowed_root_916() {
    let bench = Bench::building();
    let sneaky = format!("{}/../escape", bench.path("out").display());
    let out = bench.run_args(&[sneaky.as_str(), VERSION], &[]);
    assert_eq!(out.status.code(), Some(2), "{}", said(&out));
    assert_eq!(bench.log(), "");
}

#[test]
fn target_and_cargo_home_default_to_directories_under_the_out_dir_916() {
    let bench = Bench::building();
    let out_dir = bench.path("out");
    let mut command = bench.command(&[out_dir.to_str().unwrap(), VERSION], &[]);
    command
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_HOME");
    let out = command.output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    let log = bench.log();
    assert!(
        log.contains(&format!("target={}/", out_dir.display())),
        "{log}"
    );
    assert!(
        log.contains(&format!("home={}/", out_dir.display())),
        "{log}"
    );
}

#[test]
fn a_watch_interval_that_is_not_a_number_is_refused_916() {
    for value in ["soon", "0", "-1", ""] {
        let bench = Bench::building();
        let out = bench.run(&[("BUSFACTORY_MAC_WATCH_SECONDS", value)]);
        assert_eq!(out.status.code(), Some(2), "{value:?}: {}", said(&out));
        assert_eq!(bench.log(), "", "{value:?}");
    }
}

#[test]
fn it_warns_loudly_when_the_test_hook_replaces_the_memory_reading_916() {
    let bench = Bench::building();
    let out = bench.run(&[]);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("WARNING"),
        "{}",
        said(&out)
    );
}

#[test]
fn deploy_md_documents_the_command_the_install_sequence_and_the_fallback_916() {
    let text = fs::read_to_string(format!("{ROOT}/docs/depot/DEPLOY.md")).unwrap();
    let section = text
        .split("### The macOS client of busfactory")
        .nth(1)
        .unwrap()
        .split("### The macOS client of Rigyard")
        .next()
        .unwrap();
    assert!(section.contains("tools/macos-client.sh"));
    assert!(section.contains("owner-approved 2027-01-01"));
    assert!(section.contains("Actions are off until a release"));
    assert!(section.contains("release.yml"));
    assert!(section.contains("CARGO_HOME"));
    assert!(section.contains("BUSFACTORY_RC"));
    assert!(section.contains("ln \"$B\" \"$B.superseded.$n\""));
    assert!(section.contains("mv -f \"$B.new\" \"$B\""));
    assert!(!section.contains("copy it over the client yourself"));
}

#[test]
fn the_lock_never_lands_in_the_system_temp_folder_916() {
    let bench = Bench::building();
    let out = bench.run(&[("TMPDIR", bench.path("var-folders").to_str().unwrap())]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    assert!(!bench.path("var-folders").exists(), "{}", said(&out));
}

#[test]
fn the_build_gets_a_temp_folder_under_the_out_dir_916() {
    let bench = Bench::building();
    let out = bench.run(&[("TMPDIR", bench.path("var-folders").to_str().unwrap())]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    let expected = bench.path("out/tmp");
    assert!(
        bench.log().contains(&format!("tmp={}", expected.display())),
        "{}",
        bench.log()
    );
    assert!(expected.is_dir());
}

#[test]
fn an_empty_pid_file_counts_as_a_held_lock_916() {
    let bench = Bench::building();
    let lock = bench.path("lock");
    fs::create_dir_all(&lock).unwrap();
    fs::write(lock.join("pid"), "").unwrap();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(6), "{}", said(&out));
    assert_eq!(bench.log(), "");
    assert!(lock.exists());
}

#[test]
fn a_version_tagged_on_the_remote_is_refused_916() {
    let bench = Bench::building();
    fs::write(
        bench.path("remote-tag"),
        format!("{OTHER_SHA}\trefs/tags/v0.4.4-rc3\n"),
    )
    .unwrap();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(7), "{}", said(&out));
    assert_eq!(bench.log(), "");
}

#[test]
fn an_unreachable_remote_does_not_stop_the_build_916() {
    let bench = Bench::building();
    fs::write(bench.path("offline"), "").unwrap();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    assert!(said(&out).contains("not checked"), "{}", said(&out));
}

#[test]
fn a_local_tag_on_the_commit_being_built_is_accepted_916() {
    let bench = Bench::building();
    fs::write(bench.path("tag"), HEAD_SHA).unwrap();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    assert!(bench.log().contains("tag=v0.4.4-rc3"), "{}", bench.log());
}

#[test]
fn a_remote_tag_on_the_commit_being_built_is_accepted_916() {
    let bench = Bench::building();
    fs::write(
        bench.path("remote-tag"),
        format!("{HEAD_SHA}\trefs/tags/v0.4.4-rc3\n"),
    )
    .unwrap();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
}

#[test]
fn an_annotated_remote_tag_is_judged_by_the_commit_it_peels_to_916() {
    let bench = Bench::building();
    fs::write(
        bench.path("remote-tag"),
        format!("{OTHER_SHA}\trefs/tags/v0.4.4-rc3\n{HEAD_SHA}\trefs/tags/v0.4.4-rc3^{{}}\n"),
    )
    .unwrap();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    fs::write(
        bench.path("remote-tag"),
        format!("{HEAD_SHA}\trefs/tags/v0.4.4-rc3\n{OTHER_SHA}\trefs/tags/v0.4.4-rc3^{{}}\n"),
    )
    .unwrap();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(7), "{}", said(&out));
}

#[test]
fn ls_remote_is_capped_by_a_low_speed_limit_916() {
    let bench = Bench::building();
    let out = bench.run(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    let gitlog = fs::read_to_string(bench.path("gitlog")).unwrap();
    let call = gitlog.lines().find(|l| l.contains("ls-remote")).unwrap();
    assert!(call.contains("http.lowSpeedLimit=1"), "{call}");
    assert!(call.contains("http.lowSpeedTime=10"), "{call}");
}

#[test]
fn without_a_version_the_tag_on_head_is_used_916() {
    let bench = Bench::building();
    fs::write(bench.path("headtag"), "v0.4.4-rc3\n").unwrap();
    let out_dir = bench.path("out");
    let out = bench.run_args(&[out_dir.to_str().unwrap()], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", said(&out));
    assert!(bench.log().contains("tag=v0.4.4-rc3"), "{}", bench.log());
}

#[test]
fn deploy_md_says_a_tag_on_the_commit_being_built_is_fine_916() {
    let text = fs::read_to_string(format!("{ROOT}/docs/depot/DEPLOY.md")).unwrap();
    assert!(text.contains("unless it points at the commit being built"));
}

#[test]
fn deploy_md_says_where_the_lock_and_temp_files_go_and_to_unset_cargo_home_916() {
    let text = fs::read_to_string(format!("{ROOT}/docs/depot/DEPLOY.md")).unwrap();
    let section = text
        .split("### The macOS client of busfactory")
        .nth(1)
        .unwrap()
        .split("### The macOS client of Rigyard")
        .next()
        .unwrap();
    assert!(section.contains("BUSFACTORY_MAC_LOCK"));
    assert!(section.contains("<out dir>/tmp"));
    assert!(section.contains("unset it"));
    assert!(section.contains("git ls-remote"));
    assert!(!section.contains("TMPDIR:-/tmp"));
}
