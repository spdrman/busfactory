mod common;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use busfactory_rigyard_journal::schema::*;
use busfactory_rigyard_trust::policy::Policy;
use busfactory_rigyard_trust::Refusal;
use common::*;
use uuid::Uuid;

fn intent() -> DispatchIntent {
    DispatchIntent {
        recorded_ms: 2_000,
        target: Target {
            kind: TargetKind::Offrig,
            name: "build-box".into(),
            arch: Some(Arch::Amd64),
            id: None,
        },
        reservation_id: None,
        host_limit: None,
    }
}

fn launch() -> LaunchFacts {
    LaunchFacts {
        launched_ms: 2_500,
        handle: Some("wrapper-1".into()),
        image_digest: Some(digest("image")),
        applied_limits: Some(AppliedLimits {
            memory_max_bytes: Some(6_442_450_944),
            memory_swap_max_bytes: Some(0),
            cpu_quota_us: Some(300_000),
            cpu_period_us: Some(100_000),
            pids_max: Some(4096),
        }),
    }
}

fn failed_with(message: &str) -> Evidence {
    Evidence {
        started_ms: Some(3_000),
        ended_ms: Some(9_000),
        outcome: Outcome {
            class: OutcomeClass::CommandFailed,
            unknown_reason: None,
            end_evidence: EndEvidence::RuntimeReport,
            command_exit_code: Some(101),
            signal: None,
            raw_exit: None,
            oom: OomEvidence::None,
            error_code: None,
            message: Some(message.into()),
        },
        usage: Usage {
            peak_memory_bytes: Some(1 << 30),
            cpu_usec: Some(12_000_000),
        },
        artifacts: Artifacts::default(),
        logs: Vec::new(),
    }
}

#[test]
fn c01_canaries_in_env_dotfiles_and_the_git_remote_never_reach_the_rig() {
    let mut world = World::new();
    let sent = world.submit().expect("the clean tree is accepted");
    record(
        "C01 submit accepted with canaries only in env and denied locations",
        sent.submitted.created,
    );

    let names: Vec<&str> = sent.env.iter().map(|(name, _)| name.as_str()).collect();
    record(
        "C02 only the allow-listed variable is forwarded",
        names == ["CARGO_TERM_COLOR"],
    );

    for hidden in [".aws/", ".ssh/", ".git/"] {
        record(
            &format!("C03 {hidden} is left out and listed"),
            sent.staged.left_out.iter().any(|path| path == hidden),
        );
    }
    for hidden in [".env", ".npmrc", ".git-credentials"] {
        record(
            &format!("C04 {hidden} is left out and listed"),
            sent.staged.left_out.iter().any(|path| path == hidden),
        );
    }

    let mut rig = world.rig();
    rig.receive(&world.root, &sent.staged, &sent.env);
    let ran = rig.run(&[
        Step::Cat(".env"),
        Step::Cat(".npmrc"),
        Step::Cat(".aws/credentials"),
        Step::Cat(".ssh/id_ed25519"),
        Step::Cat(".git/config"),
        Step::Cat(".git-credentials"),
        Step::Env,
        Step::Print("done".into()),
    ]);
    record(
        "C05 the rig has none of the secret files",
        ran.stdout.matches("No such file").count() == 6,
    );
    let job_id = world.job_id(&sent);
    for line in ran.stdout.lines() {
        world.gate.append_log(job_id, "stdout", line).unwrap();
    }
    let all = canary::all();
    assert_absent(&world.places(), &all);
    record(
        "C06 no canary on the rig, in logs or in the journal (scan and grep -rFl)",
        true,
    );
}

#[test]
fn c10_a_canary_inside_an_allowed_file_refuses_the_job_and_leaves_nothing_behind() {
    let plain_b64 = STANDARD.encode(canary::ENV_PLAIN);
    let plain_hex: String = canary::ENV_PLAIN
        .bytes()
        .map(|b| format!("{b:02x}"))
        .collect();
    let url_dep = format!(
        "[dependencies]\nfoo = {{ git = \"https://ry10user:{}@git.example.invalid/foo.git\" }}\n",
        canary::URL_DEP
    );
    let cases: Vec<(&str, String, &str)> = vec![
        ("Cargo.toml", url_dep, "URL with credentials"),
        (
            "src/config.rs",
            format!("const T: &str = \"{}\";\n", canary::LOG),
            "GitHub token",
        ),
        (
            "notes/aws.txt",
            format!("key {}\n", canary::AWS),
            "AWS access key",
        ),
        (
            "notes/npm.txt",
            format!("//registry.invalid/:_authToken={}\n", canary::NPM),
            "registry auth token",
        ),
        (
            "notes/key.txt",
            "-----BEGIN OPENSSH PRIVATE KEY-----\n".to_string(),
            "private key",
        ),
        (
            "notes/bearer.txt",
            "Authorization: Bearer abcdefghijklmnopqrstuvwx\n".to_string(),
            "bearer token",
        ),
        (
            "notes/plain.txt",
            format!("password is {}\n", canary::ENV_PLAIN),
            "known secret value",
        ),
        (
            "notes/b64.txt",
            format!("blob {plain_b64}\n"),
            "known secret value",
        ),
        (
            "notes/hex.txt",
            format!("blob {plain_hex}\n"),
            "known secret value",
        ),
        (
            "notes/hex-upper.txt",
            format!("blob {}\n", plain_hex.to_uppercase()),
            "known secret value",
        ),
        (
            "notes/b64-offset-1.txt",
            format!(
                "blob {}\n",
                STANDARD.encode(format!("x{}", canary::ENV_PLAIN))
            ),
            "known secret value",
        ),
        (
            "notes/b64-offset-2.txt",
            format!(
                "blob {}\n",
                STANDARD.encode(format!("xy{}", canary::ENV_PLAIN))
            ),
            "known secret value",
        ),
        (
            "notes/b64-offset-0-inside.txt",
            format!(
                "blob {}\n",
                STANDARD.encode(format!("xyz{}tail", canary::ENV_PLAIN))
            ),
            "known secret value",
        ),
    ];
    for (path, content, kind) in cases {
        let mut world = World::new();
        write(&world.root, path, &content);
        let refusal = world.submit().err().expect("the job is refused");
        let expected = Refusal::SecretFound {
            place: path.into(),
            kind,
        };
        let shown = refusal.to_string();
        record(
            &format!("C10 {path}: refused as {kind}"),
            refusal == expected && canary::all().iter().all(|c| !shown.contains(c)),
        );
        record(
            &format!("C11 {path}: nothing journaled and nothing sent"),
            world.jobs_written() == 0 && !world.dir.path().join("rig").exists(),
        );
    }
}

#[test]
fn c20_a_credential_on_the_command_line_or_in_a_forwarded_variable_is_refused() {
    let mut world = World::new();
    let grant = world.alice.clone();
    let mut with_token = job("alice", "argv", 77);
    with_token
        .command
        .argv
        .push(format!("--token={}", canary::ARGV));
    let root = world.root.clone();
    let refusal = world
        .gate
        .submit(ALICE, &grant, with_token, &root, &client_env(), None, NOW)
        .err()
        .unwrap();
    record(
        "C20 canary in argv refused",
        matches!(refusal, Refusal::SecretFound { ref place, .. } if place == "the command line"),
    );

    world.gate.policy.allow_env.insert("DEPLOY_TOKEN".into());
    let mut env = client_env();
    env.push(("DEPLOY_TOKEN".into(), canary::BAD_ENV.into()));
    let refusal = world.submit_as("alice", &env).err().unwrap();
    record(
        "C21 credential-named variable on the allow-list is refused",
        refusal == Refusal::DeniedEnv("DEPLOY_TOKEN".into()),
    );

    world.gate.policy.allow_env.insert("BUILD_NOTE".into());
    let mut env = client_env();
    env.push(("BUILD_NOTE".into(), canary::LOG.into()));
    let refusal = world.submit_as("alice", &env).err().unwrap();
    record(
        "C22 token-shaped value in a neutral variable is refused",
        refusal == Refusal::DeniedEnv("BUILD_NOTE".into()),
    );
    record(
        "C23 nothing was journaled by the refusals",
        world.jobs_written() == 0,
    );
}

#[test]
fn c30_logs_and_receipt_messages_are_redacted_before_they_are_stored() {
    let mut world = World::new();
    let sent = world.submit().unwrap();
    let job_id = world.job_id(&sent);
    let b64 = STANDARD.encode(canary::ENV_PLAIN);
    for line in [
        format!("token is {}", canary::LOG),
        format!("from env {}", canary::ENV_TOKEN),
        format!("plain {}", canary::ENV_PLAIN),
        format!("encoded {b64}"),
        "an ordinary line".to_string(),
    ] {
        world.gate.append_log(job_id, "stderr", &line).unwrap();
    }
    let log = world.gate.read_log(ALICE, job_id).unwrap();
    record(
        "C30 stored log has no canary",
        canary::all().iter().all(|c| !log.contains(c)) && !log.contains(&b64),
    );
    record(
        "C31 ordinary lines survive",
        log.contains("an ordinary line") && log.contains("[redacted]"),
    );

    let attempt = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_1000);
    world
        .gate
        .journal
        .record_intent(job_id, attempt, &intent())
        .unwrap();
    world
        .gate
        .journal
        .confirm_launch(attempt, &launch())
        .unwrap();
    let receipt = world
        .gate
        .close(
            attempt,
            9_500,
            failed_with(&format!(
                "build step failed with {} and {}",
                canary::LOG,
                canary::ENV_PLAIN
            )),
        )
        .unwrap();
    let text = serde_json::to_string(&receipt).unwrap();
    record(
        "C32 receipt has no canary",
        canary::all().iter().all(|c| !text.contains(c)),
    );
    record(
        "C33 receipt message keeps its words",
        receipt
            .outcome
            .message
            .as_deref()
            .is_some_and(|m| m.starts_with("build step failed with [redacted]")),
    );
    assert_absent(&world.places(), &canary::all());
    record(
        "C34 no canary in logs or journal files (scan and grep -rFl)",
        true,
    );
}

#[test]
fn c40_a_required_input_that_cannot_transfer_safely_rejects_the_job_by_name() {
    let mut world = World::new();
    world.gate.policy.required_paths = vec![".env".into()];
    let refusal = world.submit().err().unwrap();
    record(
        "C40 required denied path rejected by name",
        refusal == Refusal::RequiredInputDenied(".env".into()),
    );
    record("C41 nothing journaled", world.jobs_written() == 0);

    world.gate.policy.required_paths = vec!["src/missing.rs".into()];
    let refusal = world.submit().err().unwrap();
    record(
        "C42 required missing path rejected by name",
        refusal == Refusal::RequiredInputDenied("src/missing.rs".into()),
    );
}

#[test]
fn c50_the_default_policy_sends_nothing() {
    let mut world = World::new();
    world.gate.policy = Policy::default();
    let sent = world.submit().unwrap();
    record(
        "C50 no file is transferred by default",
        sent.staged.entries.is_empty(),
    );
    record(
        "C51 no variable is forwarded by default",
        sent.env.is_empty(),
    );
    record(
        "C52 everything is listed as left out",
        sent.staged.left_out.len() >= 5,
    );
}

#[test]
fn c60_denied_locations_win_over_a_wide_allow_list() {
    let mut world = World::new();
    world.gate.policy.allow_paths = vec!["**".into()];
    let sent = world.submit().unwrap();
    let paths: Vec<&str> = sent
        .staged
        .entries
        .iter()
        .map(|e| e.path.as_str())
        .collect();
    for denied in [
        ".env",
        ".npmrc",
        ".aws/credentials",
        ".ssh/id_ed25519",
        ".git/config",
        ".git-credentials",
    ] {
        record(
            &format!("C60 {denied} is not sent even with allow-all"),
            !paths.contains(&denied),
        );
    }
    record(
        "C61 ordinary files still go",
        paths.contains(&"src/lib.rs") && paths.contains(&"Cargo.toml"),
    );
}
