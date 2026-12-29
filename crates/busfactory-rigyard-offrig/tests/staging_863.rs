mod lab863;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use busfactory_rigyard_journal::schema::OutcomeClass;
use busfactory_rigyard_offrig::dispatch::{Error, Unsupported};
use busfactory_rigyard_trust::stage;
use busfactory_rigyard_trust::Refusal;
use lab863::*;
use uuid::Uuid;

const DOTENV_CANARY: &str = "ry11dotenvcanary0000000001";
const KEY_CANARY: &str = "ry11sshkeycanary00000000002";
const TOKEN_SHAPED: &str = "ghp_RY11FILECANARY0000000000000000001";

fn put(root: &Path, path: &str, text: &str) {
    let full = root.join(path);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, text).unwrap();
}

fn below(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(listing) = fs::read_dir(dir) else {
            return;
        };
        for item in listing.flatten() {
            let relative = item.path().strip_prefix(base).unwrap().to_path_buf();
            out.push(relative.to_string_lossy().into_owned());
            if fs::symlink_metadata(item.path())
                .unwrap()
                .file_type()
                .is_dir()
            {
                walk(base, &item.path(), out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn synced(lab: &Lab, attempt: Uuid) -> PathBuf {
    lab.dir.join("far").join("synced").join(attempt.to_string())
}

fn staged(lab: &Lab, attempt: Uuid) -> PathBuf {
    lab.dir.join("work").join(attempt.to_string()).join("stage")
}

#[test]
fn an_untracked_dotenv_never_reaches_the_rig_862() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    put(&lab.root, "src/lib.rs", "pub fn answer() -> u32 { 42 }\n");
    put(&lab.root, ".env", &format!("API_TOKEN={DOTENV_CANARY}\n"));
    put(
        &lab.root,
        "app/.env.local",
        &format!("API_TOKEN={DOTENV_CANARY}\n"),
    );
    put(&lab.root, ".ssh/id_ed25519", &format!("{KEY_CANARY}\n"));
    put(
        &lab.root,
        ".git/config",
        &format!("[remote]\nurl={KEY_CANARY}\n"),
    );
    let job = lab.job(31, "rig-a", &["sync", "TOKEN-SYNC", "50"]);
    let admitted = lab.admit(&job);
    let attempt = uid(3101);
    assert_eq!(lab.run(&admitted, attempt), 0);

    let reached = below(&synced(&lab, attempt));
    println!("REACHED|{reached:?}");
    assert!(
        reached.contains(&"src/lib.rs".to_string()),
        "the allowed file must reach the rig: {reached:?}"
    );
    for denied in [".env", "app/.env.local", ".ssh", ".git"] {
        assert!(
            !reached
                .iter()
                .any(|path| path == denied || path.starts_with(&format!("{denied}/"))),
            "{denied} reached the rig: {reached:?}"
        );
    }
    for path in &reached {
        let full = synced(&lab, attempt).join(path);
        if full.is_file() {
            let text = fs::read_to_string(&full).unwrap_or_default();
            assert!(
                !text.contains(DOTENV_CANARY),
                "{path} carries the dotenv canary"
            );
            assert!(!text.contains(KEY_CANARY), "{path} carries the key canary");
        }
    }
}

#[test]
fn the_client_is_started_in_the_staged_directory_and_never_in_the_worktree_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    put(&lab.root, "src/lib.rs", "pub fn answer() -> u32 { 42 }\n");
    put(&lab.root, "sub/inner.txt", "inner\n");
    let mut job = lab.job(32, "rig-a", &["ok", "TOKEN-CWD", "50"]);
    job.command.cwd = "sub".into();
    let admitted = lab.admit(&job);
    let attempt = uid(3201);
    assert_eq!(lab.run(&admitted, attempt), 0);

    let run = &lab.runs()[0];
    let cwd = PathBuf::from(run["cwd"].as_str().unwrap());
    let stage = fs::canonicalize(staged(&lab, attempt)).unwrap();
    let worktree = fs::canonicalize(&lab.root).unwrap();
    println!(
        "CWD|client={} stage={} worktree={}",
        cwd.display(),
        stage.display(),
        worktree.display()
    );
    assert_eq!(cwd, stage.join("sub"));
    assert!(!cwd.starts_with(&worktree));
    let argv = strings(&run["argv"]);
    for word in &argv {
        assert!(
            !word.contains(worktree.to_string_lossy().as_ref()),
            "the worktree path reached the client argv: {word}"
        );
    }
    assert_eq!(
        fs::read_to_string(stage.join("src/lib.rs")).unwrap(),
        "pub fn answer() -> u32 { 42 }\n"
    );
}

#[test]
fn a_symlink_that_leaves_the_worktree_is_refused_before_launch_862() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret"), "outside").unwrap();
    put(&lab.root, "src/lib.rs", "pub fn answer() -> u32 { 42 }\n");
    symlink(outside.path().join("secret"), lab.root.join("src/leak")).unwrap();
    let job = lab.job(33, "rig-a", &["sync", "TOKEN-LINK", "50"]);
    let admitted = lab.admit(&job);
    let attempt = uid(3301);
    match lab.dispatch(&admitted, attempt) {
        Err(Error::Unsupported(_)) => {}
        Err(other) => panic!("{other}"),
        Ok(dispatched) => panic!("the job was dispatched, {:?}", dispatched.state),
    }
    assert!(lab.runs().is_empty(), "the client was started");
    assert!(!synced(&lab, attempt).exists());
    let receipts = lab.receipts(attempt);
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].outcome.class, OutcomeClass::Rejected);
    let message = receipts[0].outcome.message.clone().unwrap();
    assert!(message.contains("staging_refused"), "{message}");
}

#[test]
fn a_secret_shaped_file_refuses_the_dispatch_before_launch_862() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    put(&lab.root, "src/lib.rs", "pub fn answer() -> u32 { 42 }\n");
    put(
        &lab.root,
        "src/notes.txt",
        &format!("token {TOKEN_SHAPED}\n"),
    );
    let job = lab.job(34, "rig-a", &["sync", "TOKEN-SECRET", "50"]);
    let admitted = lab.admit(&job);
    let attempt = uid(3401);
    match lab.dispatch(&admitted, attempt) {
        Err(Error::Unsupported(_)) => {}
        Err(other) => panic!("{other}"),
        Ok(dispatched) => panic!("the job was dispatched, {:?}", dispatched.state),
    }
    assert!(lab.runs().is_empty(), "the client was started");
    let receipts = lab.receipts(attempt);
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].outcome.class, OutcomeClass::Rejected);
    let message = receipts[0].outcome.message.clone().unwrap();
    assert!(message.contains("staging_refused"), "{message}");
    assert!(
        !message.contains(TOKEN_SHAPED),
        "the receipt repeats the secret"
    );
}

#[test]
fn a_kill_in_the_middle_of_write_back_leaves_no_offrig_staging_file_in_the_worktree_861() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    put(&lab.root, "a.txt", "a-v1\n");
    let job = lab.job(35, "rig-a", &["die-writeback", "TOKEN-KILL", "50"]);
    let admitted = lab.admit(&job);
    let attempt = uid(3501);
    let _ = lab.run(&admitted, attempt);

    let in_worktree: Vec<String> = below(&lab.root)
        .into_iter()
        .filter(|path| path.contains(".offrig-writeback-stage"))
        .collect();
    assert!(
        in_worktree.is_empty(),
        "the killed client left {in_worktree:?} in the worktree"
    );
    let in_stage = below(&staged(&lab, attempt))
        .into_iter()
        .any(|path| path.starts_with(".offrig-writeback-stage."));
    assert!(in_stage, "the leftover has to be in the staged directory");
    assert_eq!(
        fs::read_to_string(lab.root.join("a.txt")).unwrap(),
        "a-v1\n"
    );
}

#[test]
fn every_deny_listed_location_stays_off_the_rig_whatever_its_case_or_depth_862() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let canary = "ry11denycanary000000000003";
    let denied = [
        ".envrc",
        "app/.env",
        ".ENV",
        "web/.Env.Local",
        "id_rsa",
        "deploy/ID_ECDSA",
        ".npmrc",
        ".netrc",
        ".pgpass",
        ".git-credentials",
        ".aws/credentials",
        ".cargo/credentials.toml",
        "lib/.git/config",
        ".git",
    ];
    for path in denied {
        put(
            &lab.root,
            path,
            &format!("url=https://user:{canary}@example.com\n"),
        );
    }
    let fine = ["src/lib.rs", "-n.txt", "two\nlines.txt", ".gitignore"];
    for path in fine {
        put(&lab.root, path, "plain\n");
    }
    let job = lab.job(36, "rig-a", &["sync", "TOKEN-DENY-ALL", "50"]);
    let admitted = lab.admit(&job);
    let attempt = uid(3601);
    assert_eq!(lab.run(&admitted, attempt), 0);

    for place in [synced(&lab, attempt), staged(&lab, attempt)] {
        let held = below(&place);
        for path in fine {
            assert!(
                held.contains(&path.to_string()),
                "{path} is missing in {}: {held:?}",
                place.display()
            );
        }
        for path in denied {
            assert!(
                !held
                    .iter()
                    .any(|seen| seen == path || seen.starts_with(&format!("{path}/"))),
                "{path} reached {}: {held:?}",
                place.display()
            );
        }
        for path in &held {
            let text = fs::read_to_string(place.join(path)).unwrap_or_default();
            assert!(
                !text.contains(canary),
                "{path} in {} carries the canary",
                place.display()
            );
        }
    }
}

#[test]
fn a_link_that_climbs_out_of_the_worktree_and_back_in_is_refused_before_launch_862() {
    type Target = Box<dyn Fn(&Path) -> String>;
    let cases: [(&str, Target); 4] = [
        ("relative", Box::new(|_| "../../outside/secret".into())),
        (
            "past the filesystem root and down again",
            Box::new(|root| {
                let real = fs::canonicalize(root).unwrap();
                let depth = real.components().count() + 4;
                format!(
                    "{}{}/.env",
                    "../".repeat(depth),
                    real.to_string_lossy().trim_start_matches('/')
                )
            }),
        ),
        (
            "out by one and back in by name",
            Box::new(|root| format!("../../{}/.env", root.file_name().unwrap().to_string_lossy())),
        ),
        (
            "through a link that climbs",
            Box::new(|root| {
                symlink("../..", root.join("src/up")).unwrap();
                "up/elsewhere/.env".into()
            }),
        ),
    ];
    for (at, (shape, target)) in cases.into_iter().enumerate() {
        let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
        put(&lab.root, "src/lib.rs", "pub fn answer() -> u32 { 42 }\n");
        put(&lab.root, ".env", &format!("API_TOKEN={DOTENV_CANARY}\n"));
        let points_at = target(&lab.root);
        symlink(&points_at, lab.root.join("src/back")).unwrap();
        let n = 37 + at as u128;
        let job = lab.job(n, "rig-a", &["sync", "TOKEN-CLIMB", "50"]);
        let admitted = lab.admit(&job);
        match lab.dispatch(&admitted, uid(n * 100 + 1)) {
            Err(Error::Unsupported(Unsupported::StagingRefused)) => {}
            Err(other) => panic!("{shape} ({points_at}): {other}"),
            Ok(dispatched) => panic!(
                "{shape} ({points_at}) was dispatched, {:?}",
                dispatched.state
            ),
        }
        assert!(lab.runs().is_empty(), "{shape}: the client was started");
    }
}

#[test]
fn a_git_repository_above_the_staged_directory_refuses_the_dispatch_863() {
    let mut lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    put(&lab.root, "src/lib.rs", "pub fn answer() -> u32 { 42 }\n");
    fs::create_dir_all(lab.dir.join(".git")).unwrap();
    fs::write(lab.dir.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
    let job = lab.job(41, "rig-a", &["sync", "TOKEN-ABOVE", "50"]);
    let admitted = lab.admit(&job);
    let attempt = uid(4101);
    match lab.dispatch(&admitted, attempt) {
        Err(Error::Unsupported(Unsupported::StagingRefused)) => {}
        Err(other) => panic!("{other}"),
        Ok(dispatched) => panic!("the job was dispatched, {:?}", dispatched.state),
    }
    assert!(lab.runs().is_empty(), "the client was started");
    let receipts = lab.receipts(attempt);
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].outcome.class, OutcomeClass::Rejected);
    let message = receipts[0].outcome.message.clone().unwrap();
    assert!(
        message.contains("staging_refused") && message.contains(".git"),
        "{message}"
    );
}

#[test]
fn a_file_that_changes_or_appears_after_the_scan_is_never_copied_863() {
    let lab = Lab::new(&[("rig-a", Mode::Far, "m1")], 2);
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("secret"), format!("{KEY_CANARY}\n")).unwrap();
    put(&lab.root, "src/lib.rs", "pub fn answer() -> u32 { 42 }\n");
    put(&lab.root, "a.txt", "a-v1\n");
    let manifest = stage::stage(&lab.root, &lab.adapter.policy, &lab.redactor).unwrap();

    put(&lab.root, "late.txt", "late\n");
    let first = lab.dir.join("copy-late");
    stage::materialize(&lab.root, &manifest, &first).unwrap();
    assert!(
        !first.join("late.txt").exists(),
        "a file made after the scan was copied"
    );

    put(&lab.root, "a.txt", "a-v2\n");
    let second = lab.dir.join("copy-changed");
    assert!(matches!(
        stage::materialize(&lab.root, &manifest, &second),
        Err(Refusal::Io(_))
    ));

    fs::remove_file(lab.root.join("a.txt")).unwrap();
    symlink(outside.path().join("secret"), lab.root.join("a.txt")).unwrap();
    let third = lab.dir.join("copy-swapped");
    assert!(matches!(
        stage::materialize(&lab.root, &manifest, &third),
        Err(Refusal::Io(_))
    ));
    for copy in [&first, &second, &third] {
        for path in below(copy) {
            let text = fs::read_to_string(copy.join(&path)).unwrap_or_default();
            assert!(
                !text.contains(KEY_CANARY),
                "{path} carries the outside file"
            );
        }
    }
}
