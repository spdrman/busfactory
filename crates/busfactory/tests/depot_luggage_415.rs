//! #415: `busfactory depot submit` sends the worktree it is run in. The fleet is a real coordinator
//! and HTTP API over the fake backend.

#![cfg(unix)]

mod common;

use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

use busfactory_depot::auth::Tokens;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::server;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::{DepotConfig, Image};
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::luggage::{unpack, LuggageLimits, LuggageManifest};
use serde_json::Value;

const TOKEN: &str = "alice-token-0123456789";

struct Fleet {
    dir: tempfile::TempDir,
    address: String,
    _runtime: tokio::runtime::Runtime,
}

fn fleet() -> Fleet {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000));
    let backend = Arc::new(FakeBackend::new(clock.clone()));
    let mut config = DepotConfig::default();
    config.server.state_dir = dir.path().join("state");
    config.images.insert(
        "rust".into(),
        Image {
            reference: format!("registry.local/depot@sha256:{}", "a".repeat(64)),
            platform: Default::default(),
            toolchains: Vec::new(),
        },
    );
    let tokens = dir.path().join("tokens.json");
    std::fs::write(
        &tokens,
        format!(r#"{{"tokens":[{{"principal":"alice","token":"{TOKEN}"}}]}}"#),
    )
    .unwrap();
    std::fs::set_permissions(&tokens, std::fs::Permissions::from_mode(0o600)).unwrap();
    let tokens = Tokens::load(&tokens).unwrap();
    let coordinator = Coordinator::open(config, None, backend, clock).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let address = listener.local_addr().unwrap().to_string();
    runtime.spawn(server::serve(
        coordinator,
        tokens,
        listener,
        std::future::pending(),
    ));
    Fleet {
        dir,
        address,
        _runtime: runtime,
    }
}

impl Fleet {
    /// A client config; `roots` fills `client.workspace_roots`.
    fn config(&self, name: &str, roots: &[&Path]) -> PathBuf {
        let token = self.dir.path().join("token");
        std::fs::write(&token, TOKEN).unwrap();
        let path = self.dir.path().join(name);
        let text = format!(
            "[client]\nurl = \"http://{}\"\ntoken_file = {token:?}\nworkspace_roots = {roots:?}\n[images.rust]\nreference = \"registry.local/depot@sha256:{}\"\n",
            self.address,
            "a".repeat(64)
        );
        std::fs::write(&path, text).unwrap();
        path
    }

    /// `busfactory depot <args>` run in `cwd`.
    fn depot(&self, config: &Path, cwd: &Path, args: &[&str]) -> Output {
        common::command(&self.dir.path().join("home"))
            .current_dir(cwd)
            .env_remove("DEPOT_CONFIG")
            .arg("depot")
            .arg("--config")
            .arg(config)
            .args(args)
            .output()
            .unwrap()
    }

    fn submit(&self, config: &Path, cwd: &Path, extra: &[&str]) -> Output {
        let mut args = vec!["submit", "--json", "--profile", "lint"];
        args.extend(extra);
        args.extend(["--", "true"]);
        self.depot(config, cwd, &args)
    }

    fn passengers(&self, config: &Path) -> usize {
        let out = self.depot(config, self.dir.path(), &["passengers", "--json"]);
        let page: Value = serde_json::from_slice(&out.stdout).unwrap();
        page["passengers"].as_array().unwrap().len()
    }

    /// What the coordinator kept under `digest`, extracted as a bus would.
    fn extracted(&self, digest: &str, name: &str) -> PathBuf {
        let kept = self.dir.path().join("state/luggage");
        let manifest: LuggageManifest =
            serde_json::from_slice(&std::fs::read(kept.join(format!("{digest}.json"))).unwrap())
                .unwrap();
        let dest = self.dir.path().join(name);
        unpack(
            &kept.join(format!("{digest}.tar.zst")),
            &manifest,
            digest,
            Some(&dest),
            &LuggageLimits::default(),
        )
        .unwrap();
        dest
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        common::stderr(&out)
    );
}

/// A repository with an edit, an untracked file and a secret.
fn worktree(under: &Path, name: &str) -> PathBuf {
    let repo = under.join(name);
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("src/lib.rs"), "committed").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "first"]);
    std::fs::write(repo.join("src/lib.rs"), format!("edited in {name}")).unwrap();
    std::fs::write(repo.join("new.rs"), "untracked").unwrap();
    std::fs::write(repo.join(".env"), "TOKEN=1").unwrap();
    repo
}

fn accepted(out: &Output) -> Value {
    assert_eq!(out.status.code(), Some(0), "{}", common::stderr(out));
    serde_json::from_slice(&out.stdout).unwrap()
}

fn refused(out: &Output, code: i32, error: &str) {
    assert_eq!(out.status.code(), Some(code), "{}", common::stderr(out));
    assert!(
        common::stderr(out).contains(error),
        "{}",
        common::stderr(out)
    );
    assert!(out.stdout.is_empty());
}

#[test]
fn submit_sends_the_whole_worktree_it_is_run_in() {
    let fleet = fleet();
    let config = fleet.config("depot.toml", &[]);
    let repo = worktree(fleet.dir.path(), "repo");

    // From a subdirectory it is still the worktree that goes.
    let out = fleet.submit(&config, &repo.join("src"), &[]);
    let reply = accepted(&out);
    let digest = reply["luggage"].as_str().expect("a luggage").to_string();
    assert!(common::stderr(&out).contains(".env"), "the user is told");
    let passenger = reply["ticket_id"].as_str().unwrap();
    let status = fleet.depot(&config, &repo, &["status", passenger, "--json"]);
    assert_eq!(accepted(&status)["request"]["luggage"], digest.as_str());

    let sent = fleet.extracted(&digest, "sent");
    assert_eq!(
        std::fs::read_to_string(sent.join("src/lib.rs")).unwrap(),
        "edited in repo"
    );
    assert!(sent.join("new.rs").exists());
    assert!(!sent.join(".env").exists() && !sent.join(".git").exists());

    // The same tree is one luggage.
    let again = fleet.submit(&config, &repo, &[]);
    assert_eq!(accepted(&again)["luggage"], digest.as_str());
    assert!(common::stderr(&again).contains("already there"));
}

#[test]
fn only_directories_inside_the_workspace_roots_are_sent() {
    let fleet = fleet();
    let repo = worktree(fleet.dir.path(), "repo");
    let other = worktree(fleet.dir.path(), "other");
    let other_arg = other.to_str().unwrap();

    // With nothing configured: the current worktree and what is under it.
    let none = fleet.config("none.toml", &[]);
    refused(
        &fleet.submit(&none, &repo, &["--workspace", other_arg]),
        202,
        "outside the workspace roots",
    );
    assert_eq!(fleet.passengers(&none), 0);
    let src = accepted(&fleet.submit(&none, &repo, &["--workspace", "src"]));
    let sent = fleet.extracted(src["luggage"].as_str().unwrap(), "src-only");
    assert!(sent.join("lib.rs").exists() && !sent.join("new.rs").exists());

    // Configured roots replace that default, in both directions.
    let listed = fleet.config("listed.toml", &[&other]);
    let named = accepted(&fleet.submit(&listed, &repo, &["--workspace", other_arg]));
    let sent = fleet.extracted(named["luggage"].as_str().unwrap(), "named");
    assert_eq!(
        std::fs::read_to_string(sent.join("src/lib.rs")).unwrap(),
        "edited in other"
    );
    refused(
        &fleet.submit(&listed, &repo, &[]),
        202,
        "outside the workspace roots",
    );
    assert_eq!(fleet.passengers(&listed), 2);
}

#[test]
fn a_luggage_that_cannot_be_made_leaves_no_passenger() {
    let fleet = fleet();
    let config = fleet.config("depot.toml", &[]);
    let repo = worktree(fleet.dir.path(), "repo");
    symlink("/etc/passwd", repo.join("escape")).unwrap();

    refused(&fleet.submit(&config, &repo, &[]), 201, "luggage_invalid");

    assert_eq!(fleet.passengers(&config), 0);
}

#[test]
fn outside_a_worktree_nothing_is_sent_and_it_says_so() {
    let fleet = fleet();
    let config = fleet.config("depot.toml", &[]);

    let out = fleet.submit(&config, fleet.dir.path(), &[]);

    assert_eq!(accepted(&out)["luggage"], Value::Null);
    assert!(common::stderr(&out).contains("no source is sent"));
}
