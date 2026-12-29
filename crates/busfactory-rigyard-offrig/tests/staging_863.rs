mod lab863;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use busfactory_rigyard_journal::schema::OutcomeClass;
use busfactory_rigyard_offrig::dispatch::Error;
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
    assert!(lab.invocations().is_empty(), "the client was started");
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
    assert!(lab.invocations().is_empty(), "the client was started");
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
