#[path = "common/fleet_rig.rs"]
mod fleet_rig;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use busfactory_depot::auth::Principal;
use busfactory_depot::cli::DepotCli;
use busfactory_depot::coordinator::Coordinator;
use busfactory_depot::roster::{BusChange, Standing};
use busfactory_depot_core::backend::service_name;
use busfactory_depot_core::clock::FakeClock;
use busfactory_depot_core::config::DepotConfig;
use busfactory_depot_core::fake::FakeBackend;
use busfactory_depot_core::{PassengerState, TicketId};
use busfactory_rigyard_journal::Journal;
use clap::CommandFactory;
use fleet_rig::{alice, request, size, START};
use rusqlite::Connection;
use sha2::{Digest, Sha256};

const BUSES: [&str; 2] = ["bus-a", "bus-b"];

fn docs() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/rigyard/ry-17")
}

fn rows(name: &str) -> Vec<Vec<String>> {
    let path = docs().join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{} is missing: {e}", path.display()));
    let mut rows = Vec::new();
    let (mut row, mut field, mut quoted) = (Vec::new(), String::new(), false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            ('"', _) => quoted = !quoted,
            (',', false) => row.push(std::mem::take(&mut field)),
            ('\n', false) => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            _ => field.push(c),
        }
    }
    rows
}

fn sha256(path: &Path) -> String {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

struct Yard {
    dir: tempfile::TempDir,
    clock: Arc<FakeClock>,
    backend: Arc<FakeBackend>,
    coordinator: Option<Arc<Coordinator>>,
    steps: Vec<String>,
}

impl Yard {
    fn build() -> Yard {
        let dir = tempfile::tempdir().unwrap();
        let config = format!(
            "[server]\nstate_dir = {:?}\n\n[images.rust]\nreference = \"registry.local/depot-rust@sha256:{}\"\n",
            dir.path().join("state"),
            "a".repeat(64)
        );
        std::fs::write(dir.path().join("config.toml"), config).unwrap();
        let clock = Arc::new(FakeClock::at(START));
        let backend = Arc::new(FakeBackend::new(clock.clone()));
        for bus in BUSES {
            backend.add_bus(bus, size(4, 8));
        }
        let mut yard = Yard {
            dir,
            clock,
            backend,
            coordinator: None,
            steps: Vec::new(),
        };
        yard.start();
        yard
    }

    fn config_file(&self) -> PathBuf {
        self.dir.path().join("config.toml")
    }

    fn journal(&self) -> PathBuf {
        self.dir.path().join("state/journal.sqlite")
    }

    fn start(&mut self) {
        let config = DepotConfig::load(Some(&self.config_file())).unwrap();
        self.coordinator = Some(
            Coordinator::open(config, None, self.backend.clone(), self.clock.clone()).unwrap(),
        );
    }

    fn depot(&self) -> &Arc<Coordinator> {
        self.coordinator.as_ref().expect("the coordinator runs")
    }

    fn submit(&self, key: &str) -> TicketId {
        self.depot()
            .submit(&alice(), &request(key, 4))
            .unwrap()
            .ticket_id
    }

    fn state(&self, passenger: TicketId) -> PassengerState {
        self.depot().status(&alice(), passenger).unwrap().state
    }

    async fn tick(&self) {
        self.depot().reconcile().await.unwrap();
        self.depot().reconcile().await.unwrap();
    }

    async fn end(&self, passenger: TicketId, code: i32) {
        self.backend
            .finish(&service_name("local", passenger, 1), code);
        self.tick().await;
    }

    async fn stand(&self, standing: Standing) -> usize {
        let operator = Principal {
            name: "op".into(),
            operator: true,
        };
        let mut riding = 0;
        for bus in BUSES {
            riding += self
                .depot()
                .set_bus(
                    &operator,
                    bus,
                    &BusChange {
                        standing,
                        why: "Swarm retirement rehearsal".into(),
                        now: false,
                    },
                )
                .await
                .unwrap();
        }
        riding
    }

    fn trips(&self) -> BTreeMap<String, u32> {
        let db = Connection::open(self.journal()).unwrap();
        let mut statement = db
            .prepare("SELECT state, COUNT(*) FROM trips GROUP BY state")
            .unwrap();
        statement
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn copy_journal(&self, to: &str) -> PathBuf {
        let folder = self.dir.path().join(to);
        std::fs::create_dir_all(&folder).unwrap();
        for suffix in ["", "-wal", "-shm"] {
            let from = self
                .dir
                .path()
                .join(format!("state/journal.sqlite{suffix}"));
            if from.exists() {
                std::fs::copy(&from, folder.join(format!("journal.sqlite{suffix}"))).unwrap();
            }
        }
        folder.join("journal.sqlite")
    }

    fn step(&mut self, id: &str, facts: String) {
        println!("STEP {id} ok: {facts}");
        self.steps.push(id.to_string());
    }
}

struct Loaded {
    done: TicketId,
    failed: TicketId,
    riding: [TicketId; 2],
    waiting: TicketId,
}

async fn loaded(yard: &Yard) -> Loaded {
    let done = yard.submit("done");
    let failed = yard.submit("failed");
    yard.tick().await;
    yard.end(done, 0).await;
    yard.end(failed, 3).await;
    let riding = [yard.submit("riding-a"), yard.submit("riding-b")];
    yard.tick().await;
    let waiting = yard.submit("waiting");
    yard.tick().await;
    Loaded {
        done,
        failed,
        riding,
        waiting,
    }
}

#[tokio::test]
async fn the_runbook_and_the_rollback_run_against_a_fixture_built_fleet_869() {
    let mut yard = Yard::build();
    let load = loaded(&yard).await;
    let config_before = sha256(&yard.config_file());

    let inventory = yard.trips();
    assert_eq!(
        inventory,
        BTreeMap::from([
            ("failed".to_string(), 1),
            ("queued".to_string(), 1),
            ("running".to_string(), 2),
            ("succeeded".to_string(), 1),
        ])
    );
    yard.step("R1", format!("trips by state {inventory:?}"));

    let riding = yard.stand(Standing::Maintenance).await;
    assert_eq!(riding, 2);
    let late = yard.submit("late");
    yard.tick().await;
    assert_eq!(yard.state(late), PassengerState::Queued);
    assert_eq!(yard.state(load.waiting), PassengerState::Queued);
    for passenger in load.riding {
        assert_eq!(yard.state(passenger), PassengerState::Running);
    }
    yard.step(
        "R2",
        format!("{riding} passengers still riding, 2 queued, nothing new started"),
    );

    for passenger in load.riding {
        yard.end(passenger, 0).await;
    }
    for passenger in [load.waiting, late] {
        assert_eq!(yard.state(passenger), PassengerState::Queued);
        yard.depot().cancel(&alice(), passenger).unwrap();
    }
    yard.tick().await;
    let all = [
        load.done,
        load.failed,
        load.riding[0],
        load.riding[1],
        load.waiting,
        late,
    ];
    let settled: Vec<PassengerState> = all.iter().map(|id| yard.state(*id)).collect();
    assert!(
        settled.iter().all(|state| state.is_terminal()),
        "{settled:?}"
    );
    let at_rest = yard.trips();
    assert_eq!(
        at_rest,
        BTreeMap::from([
            ("cancelled".to_string(), 2),
            ("failed".to_string(), 1),
            ("succeeded".to_string(), 3),
        ])
    );
    yard.step("R3", format!("trips by state {at_rest:?}, none live"));

    yard.coordinator = None;
    let source_hash = sha256(&yard.journal());
    yard.step(
        "R4",
        format!("coordinator stopped, journal sha256 {source_hash}"),
    );

    let copy = yard.copy_journal("archive");
    assert_eq!(sha256(&copy), source_hash);
    yard.step(
        "R5",
        format!("copy at {} has the same sha256", copy.display()),
    );

    let rigyard = yard.dir.path().join("rigyard/depot-archive.sqlite");
    std::fs::create_dir_all(rigyard.parent().unwrap()).unwrap();
    let mut archive = Journal::open(&rigyard).unwrap();
    let report = archive.import_depot(&copy, START + 1).unwrap();
    assert_eq!(
        (report.passengers_in, report.jobs_out, report.attempts_out),
        (6, 6, 6)
    );
    assert_eq!(report.receipts_out, 6);
    let classes: BTreeMap<String, u32> = report
        .receipts_by_class
        .clone()
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .collect();
    assert_eq!(
        classes,
        BTreeMap::from([
            ("cancelled".to_string(), 2),
            ("command_failed".to_string(), 1),
            ("succeeded".to_string(), 3),
        ])
    );
    assert!(report.refused.is_empty(), "{:?}", report.refused);
    assert_eq!(report.downgraded_to_unknown, 0);
    let tally = archive.tally().unwrap();
    assert_eq!((tally.jobs, tally.held), (6, 0));
    assert!(archive.check().unwrap().is_empty());
    yard.step(
        "R6",
        format!(
            "6 passengers in, 6 jobs out, receipts {:?}, 0 held, 0 refused, left behind {:?}",
            report.receipts_by_class, report.not_imported_rows
        ),
    );

    assert_eq!(sha256(&yard.journal()), source_hash);
    assert_eq!(sha256(&copy), source_hash);
    assert_eq!(sha256(&yard.config_file()), config_before);
    yard.step(
        "R7",
        "the Depot journal, its copy and the config file have the hashes they had".to_string(),
    );

    let version: u32 = Connection::open(yard.journal())
        .unwrap()
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(version, 100);
    yard.start();
    yard.step(
        "B1",
        format!("coordinator opened the journal again, version {version}"),
    );

    let after: Vec<PassengerState> = all.iter().map(|id| yard.state(*id)).collect();
    assert_eq!(after, settled);
    yard.step(
        "B2",
        "all 6 passengers read back in the state they were left in".to_string(),
    );

    yard.stand(Standing::In).await;
    yard.tick().await;
    yard.step("B3", "both buses are back in placement".to_string());

    let back = yard.submit("after-rollback");
    yard.tick().await;
    assert_eq!(yard.state(back), PassengerState::Running);
    yard.end(back, 0).await;
    assert_eq!(yard.state(back), PassengerState::Succeeded);
    yard.step(
        "B4",
        "a new passenger started on a bus and succeeded".to_string(),
    );

    yard.coordinator = None;
    let second = yard.copy_journal("archive-2");
    let again = archive.import_depot(&second, START + 2).unwrap();
    assert_eq!((again.already_imported, again.jobs_out), (6, 1));
    assert_eq!(archive.tally().unwrap().jobs, 7);
    yard.step(
        "B5",
        "a second import took the 1 new passenger and skipped the 6 it had".to_string(),
    );

    let written: Vec<String> = rows("runbook-steps.csv")
        .into_iter()
        .skip(1)
        .map(|row| row[0].clone())
        .collect();
    assert_eq!(
        written, yard.steps,
        "runbook-steps.csv and the rehearsal differ"
    );
}

#[tokio::test]
async fn a_retirement_given_up_after_the_drain_needs_no_restart_869() {
    let yard = Yard::build();
    let load = loaded(&yard).await;
    assert_eq!(yard.stand(Standing::Maintenance).await, 2);
    yard.tick().await;
    assert_eq!(yard.state(load.waiting), PassengerState::Queued);
    yard.end(load.riding[0], 0).await;
    assert_eq!(yard.state(load.waiting), PassengerState::Queued);
    yard.stand(Standing::In).await;
    yard.tick().await;
    assert_eq!(yard.state(load.waiting), PassengerState::Running);
    assert_eq!(yard.state(load.riding[1]), PassengerState::Running);
}

#[test]
fn the_runbook_steps_have_an_action_and_a_check_each_869() {
    let all = rows("runbook-steps.csv");
    assert_eq!(all[0], ["id", "phase", "action", "check", "stop_point"]);
    let text = std::fs::read_to_string(docs().join("runbook.md")).expect("runbook.md is missing");
    for row in &all[1..] {
        assert_eq!(row.len(), 5, "{row:?}");
        assert!(["retire", "rollback"].contains(&row[1].as_str()), "{row:?}");
        assert!(row.iter().all(|field| !field.trim().is_empty()), "{row:?}");
        assert!(
            text.contains(&format!("| {} |", row[0])),
            "runbook.md has no row for step {}",
            row[0]
        );
    }
}

#[test]
fn every_workflow_has_a_parity_verdict_evidence_and_a_decision_with_two_alternatives_869() {
    let all = rows("parity.csv");
    assert_eq!(
        all[0],
        [
            "id",
            "workflow",
            "depot_surface",
            "depot_evidence",
            "rigyard_equivalent",
            "parity",
            "parity_evidence",
            "decision",
            "votes",
            "alternative_1",
            "alternative_2",
            "blocker"
        ]
    );
    let root = docs().join("../../..");
    let decision =
        std::fs::read_to_string(docs().join("decision.md")).expect("decision.md is missing");
    let reruns = rows("reruns.csv");
    assert_eq!(
        reruns[0],
        ["job", "ticket", "commit", "command", "passed", "failed", "rows"]
    );
    let mut ids = BTreeSet::new();
    for row in &all[1..] {
        let id = &row[0];
        assert_eq!(row.len(), 12, "{id}");
        assert!(ids.insert(id.clone()), "{id} is there twice");
        assert!(
            row.iter().all(|field| !field.trim().is_empty()),
            "{id}: {row:?}"
        );
        assert!(
            ["PASS", "FAIL", "UNPROVEN"].contains(&row[5].as_str()),
            "{id}: {}",
            row[5]
        );
        assert!(
            ["retire", "defer", "keep"].contains(&row[7].as_str()),
            "{id}: {}",
            row[7]
        );
        let votes: Vec<u32> = row[8].split('/').map(|n| n.parse().unwrap()).collect();
        assert_eq!(votes.len(), 3, "{id}: votes are retire/defer/keep");
        assert_eq!(votes.iter().sum::<u32>(), 10, "{id}: ten seats");
        let winner = ["retire", "defer", "keep"][(0..3).max_by_key(|n| votes[*n]).unwrap()];
        assert_eq!(winner, row[7], "{id}: the decision is not the largest vote");
        let again: Vec<&Vec<String>> = reruns[1..]
            .iter()
            .filter(|rerun| rerun[6].split_whitespace().any(|named| named == id))
            .collect();
        if row[5] == "PASS" {
            assert!(
                !again.is_empty(),
                "{id}: PASS needs a job run again for this record in reruns.csv"
            );
        }
        for rerun in again {
            assert_eq!(rerun.len(), 7, "{id}: {rerun:?}");
            assert_eq!(rerun[2].len(), 40, "{id}: {} is no full commit", rerun[2]);
            assert!(
                row[6].contains(&format!("RERUN job {}", rerun[0])),
                "{id}: the row does not name its rerun job {}",
                rerun[0]
            );
            if row[5] == "PASS" {
                assert_eq!(rerun[5], "0", "{id}: job {} had failures", rerun[0]);
                assert!(
                    rerun[4].parse::<u32>().unwrap() > 0,
                    "{id}: job {} ran no test",
                    rerun[0]
                );
            }
        }
        for word in row[3].split_whitespace().chain(row[6].split_whitespace()) {
            let path = word.trim_matches(|c: char| ",;()".contains(c));
            if path.starts_with("docs/") || path.starts_with("crates/") {
                assert!(root.join(path).exists(), "{id}: {path} does not exist");
            }
        }
        assert!(
            decision.contains(&format!("| {id} |")),
            "decision.md has no row for {id}"
        );
    }
    let surface: String = all[1..].iter().map(|row| format!(" {} ", row[2])).collect();
    let command = DepotCli::command();
    let mut missing = Vec::new();
    for action in command.get_subcommands() {
        if !surface.contains(&format!(" {} ", action.get_name())) {
            missing.push(action.get_name().to_string());
        }
    }
    let run = command.find_subcommand("run").unwrap();
    for flag in run.get_arguments().filter_map(|arg| arg.get_long()) {
        if !surface.contains(&format!(" --{flag} ")) {
            missing.push(format!("--{flag}"));
        }
    }
    assert!(
        missing.is_empty(),
        "parity.csv names no workflow for {missing:?}"
    );
}

#[test]
fn the_decision_and_gate_s_are_written_down_once_each_869() {
    let text = std::fs::read_to_string(docs().join("decision.md")).expect("decision.md is missing");
    let count = |start: &str, words: [&str; 3]| {
        text.lines()
            .filter(|line| words.iter().any(|word| *line == format!("{start}{word}")))
            .count()
    };
    assert_eq!(count("Decision: ", ["retire", "defer", "keep"]), 1);
    assert_eq!(count("Gate S: ", ["PASS", "FAIL", "UNPROVEN"]), 1);
    let all = rows("parity.csv");
    let tally =
        |column: usize, word: &str| all[1..].iter().filter(|row| row[column] == word).count();
    for line in [
        format!(
            "Parity, {} rows: {} PASS, {} FAIL, {} UNPROVEN.",
            all.len() - 1,
            tally(5, "PASS"),
            tally(5, "FAIL"),
            tally(5, "UNPROVEN")
        ),
        format!(
            "Rows by decision, {} rows: {} defer, {} retire, {} keep.",
            all.len() - 1,
            tally(7, "defer"),
            tally(7, "retire"),
            tally(7, "keep")
        ),
        "Seats on the whole question, ten seats: 1 retire, 8 defer, 1 keep.".to_string(),
        "Recorded on #869 as the decision of this ticket.".to_string(),
    ] {
        assert!(
            text.lines().any(|have| have == line),
            "decision.md has no line: {line}"
        );
    }
    for heading in [
        "## Alternatives",
        "## What the panel disagreed about",
        "## Remaining blockers",
    ] {
        assert!(text.contains(heading), "decision.md has no {heading}");
    }
}
