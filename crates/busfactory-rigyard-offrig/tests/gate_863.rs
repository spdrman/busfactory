mod lab863;

use std::fs;
use std::path::Path;

use busfactory_rigyard_journal::schema::OutcomeClass;
use busfactory_rigyard_journal::Journal;
use busfactory_rigyard_trust::authority::Authority;
use busfactory_rigyard_trust::gate::Gate;
use busfactory_rigyard_trust::policy::Policy;
use busfactory_rigyard_trust::redact::Redactor;
use lab863::*;

const OPERATOR: &str = "operator-token-ry11-0001";
const ALICE: &str = "alice-token-ry11-000001";
const ENV_TOKEN: &str = "ghp_RY11ENVCANARY00000000000000000001";
const ENV_PLAIN: &str = "ry11-plain-canary-value-0001";
const DOTENV: &str = "ry11dotenvcanary0000000001";

fn write(root: &Path, path: &str, text: &str) {
    let full = root.join(path);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, text).unwrap();
}

#[test]
fn a_job_that_came_through_the_trust_gate_dispatches_and_no_canary_reaches_the_client_863() {
    let mut lab = Lab::new(&[("build-box", Mode::Far, "m1")], 2);
    write(&lab.root, "src/lib.rs", "pub fn answer() -> u32 { 42 }\n");
    write(&lab.root, "Cargo.toml", "[package]\nname = \"fixture\"\n");
    write(&lab.root, ".env", &format!("API_TOKEN={DOTENV}\n"));

    let mut authority = Authority::new([0x11; 32]);
    authority.enroll("operator", true, OPERATOR).unwrap();
    authority.enroll("alice", false, ALICE).unwrap();
    authority.register_rig("build-box", [0x22; 32]);
    let grant = authority
        .issue(OPERATOR, "alice", "busfactory", "build-box", 2_000_000)
        .unwrap();
    let mut gate = Gate {
        authority,
        policy: Policy {
            allow_paths: ["src/**", "Cargo.toml"].map(String::from).to_vec(),
            allow_env: ["CARGO_TERM_COLOR"].map(String::from).into_iter().collect(),
            ..Policy::default()
        },
        journal: Journal::open(&lab.dir.join("store").join("journal.sqlite")).unwrap(),
        redactor: Redactor::default(),
        logs: lab.dir.join("logs"),
    };
    let mut job = lab.job(20, "build-box", &["ok", "TOKEN-GATE"]);
    job.principal.name = "alice".into();
    job.trust.project_trust_digest = None;
    let client_env: Vec<(String, String)> = [
        ("CARGO_TERM_COLOR", "never"),
        ("GITHUB_TOKEN", ENV_TOKEN),
        ("RY11_SERVICE_PASSWORD", ENV_PLAIN),
    ]
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .to_vec();
    let root = lab.root.clone();
    let sent = gate
        .submit(ALICE, &grant, job, &root, &client_env, None, 10_000)
        .unwrap();
    let job_id = sent.submitted.job_id;
    lab.redactor = gate.redactor.clone();

    lab.ledger
        .submit(
            &busfactory_rigyard_admission::model::Submission::from_job(
                &lab.adapter.store.journal.job(job_id).unwrap().unwrap(),
                1,
            ),
            1,
        )
        .unwrap();
    lab.ledger.admit(1).unwrap();
    let admitted = match lab.ledger.status(job_id, 1, 1).unwrap() {
        busfactory_rigyard_admission::model::Status::Admitted(admitted) => admitted,
        other => panic!("{other:?}"),
    };
    let attempt = uid(2001);
    assert_eq!(lab.run(&admitted, attempt), 0);

    let argv = strings(&lab.runs()[0]["argv"]);
    let forwarded = flag_values(&argv, "-e");
    assert!(
        forwarded.contains(&"CARGO_TERM_COLOR=never".to_string()),
        "{forwarded:?}"
    );
    assert_eq!(forwarded.len(), 2, "{forwarded:?}");
    assert_eq!(
        lab.receipts(attempt)[0].outcome.class,
        OutcomeClass::Succeeded
    );

    let mut needles = vec![ENV_TOKEN, ENV_PLAIN, DOTENV];
    needles.sort_unstable();
    for place in [
        lab.bin(),
        lab.dir.join("work"),
        lab.dir.join("store"),
        lab.dir.join("far"),
    ] {
        for file in files_under(&place) {
            let bytes = fs::read(&file).unwrap();
            for needle in &needles {
                assert!(
                    !bytes.windows(needle.len()).any(|w| w == needle.as_bytes()),
                    "{} holds a canary",
                    file.display()
                );
            }
        }
    }
}

fn files_under(path: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let Ok(meta) = fs::symlink_metadata(path) else {
        return out;
    };
    if meta.is_file() {
        out.push(path.to_path_buf());
    } else if meta.is_dir() {
        for entry in fs::read_dir(path).unwrap() {
            out.extend(files_under(&entry.unwrap().path()));
        }
    }
    out
}
