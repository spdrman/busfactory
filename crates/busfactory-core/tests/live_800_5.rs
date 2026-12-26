use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use busfactory_core::live::{
    journal_path, recover, resume, Action, CliEnd, CliFact, CliJournal, Ground, Next, Restart,
    ResumeError,
};
use busfactory_core::route::compile::compile;
use busfactory_core::route::durable::{attempts, Input, Run};
use busfactory_core::route::Route;
use busfactory_core::{driver::discover::discover, Redactor};
use uuid::Uuid;

const CLI: Uuid = Uuid::from_u128(1);
const SESSION: Uuid = Uuid::from_u128(7);
const DELIVERY: Uuid = Uuid::from_u128(3);
const BEGAN: &str = "Fri Dec 25 10:00:00 2026";

#[derive(Default)]
struct FakeGround {
    alive: Vec<(u32, String)>,
    transcript: Option<bool>,
    ended: Mutex<Vec<u32>>,
    asked: Mutex<u32>,
}

#[async_trait::async_trait]
impl Ground for FakeGround {
    async fn began(&self, pid: u32) -> Option<String> {
        self.alive
            .iter()
            .find(|(p, _)| *p == pid)
            .map(|(_, b)| b.clone())
    }

    async fn end(&self, pid: u32) {
        self.ended.lock().unwrap().push(pid);
    }

    async fn delivery_seen(&self, _: Uuid, _: &Path, _: Uuid) -> Option<bool> {
        *self.asked.lock().unwrap() += 1;
        self.transcript
    }
}

fn facts() -> Vec<CliFact> {
    vec![
        CliFact::Starting {
            stop: "build".to_owned(),
            attempt: 1,
            account: "claude".to_owned(),
            session: SESSION,
            cwd: PathBuf::from("/repo"),
            replaces: None,
        },
        CliFact::Started {
            pid: 42,
            began: BEGAN.to_owned(),
        },
        CliFact::PromptSending {
            delivery: DELIVERY,
            sha256: "00".to_owned(),
        },
        CliFact::PromptSeen { delivery: DELIVERY },
        CliFact::Result {
            completed: true,
            summary_file: "out-build.txt".to_owned(),
        },
        CliFact::Ended {
            end: CliEnd::Exited { code: 1 },
        },
    ]
}

fn written(dir: &Path, attempt: Uuid, count: usize) {
    let mut journal = CliJournal::open(dir, attempt).unwrap();
    for fact in facts().into_iter().take(count) {
        journal.record(CLI, fact).unwrap();
    }
}

struct Case<'a> {
    dir: &'a Path,
    attempt: Uuid,
    ground: &'a FakeGround,
    yes: bool,
    approved: Option<&'a str>,
    resend: BTreeSet<Uuid>,
}

impl<'a> Case<'a> {
    fn new(dir: &'a Path, ground: &'a FakeGround) -> Self {
        Self {
            dir,
            attempt: Uuid::from_u128(100),
            ground,
            yes: true,
            approved: Some("digest-a"),
            resend: BTreeSet::new(),
        }
    }

    async fn run(&self) -> Result<Vec<busfactory_core::live::Plan>, ResumeError> {
        resume(&Restart {
            dir: self.dir,
            attempt: self.attempt,
            ground: self.ground,
            yes: self.yes,
            approved: self.approved,
            digest: "digest-a",
            resend: &self.resend,
        })
        .await
    }
}

fn only(plans: Vec<busfactory_core::live::Plan>) -> Action {
    assert_eq!(plans.len(), 1, "{plans:?}");
    plans.into_iter().next().unwrap().action
}

#[test]
fn a_record_is_on_disk_before_record_returns_and_reads_back() {
    let dir = tempfile::tempdir().unwrap();
    let attempt = Uuid::from_u128(100);
    written(dir.path(), attempt, 3);
    let text = std::fs::read_to_string(journal_path(dir.path(), attempt)).unwrap();
    assert_eq!(text.lines().count(), 3);
    let again = CliJournal::open(dir.path(), attempt).unwrap();
    let records = again.records().unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(records[2].seq, 3);
    assert_eq!(records[0].version, 1);
}

#[test]
fn a_cut_at_every_byte_keeps_whole_records_and_the_next_one_goes_on_from_them() {
    let dir = tempfile::tempdir().unwrap();
    let attempt = Uuid::from_u128(100);
    written(dir.path(), attempt, 6);
    let path = journal_path(dir.path(), attempt);
    let whole = std::fs::read(&path).unwrap();
    for cut in 0..=whole.len() {
        let copy = tempfile::tempdir().unwrap();
        std::fs::write(journal_path(copy.path(), attempt), &whole[..cut]).unwrap();
        let complete = whole[..cut].iter().filter(|b| **b == b'\n').count();
        let mut journal = CliJournal::open(copy.path(), attempt).unwrap();
        assert_eq!(journal.records().unwrap().len(), complete, "cut {cut}");
        journal.record(CLI, CliFact::Unknown).unwrap();
        let records = CliJournal::open(copy.path(), attempt)
            .unwrap()
            .records()
            .unwrap();
        assert_eq!(records.len(), complete + 1, "cut {cut}");
        assert_eq!(records[complete].seq, complete as u64 + 1);
    }
}

#[tokio::test]
async fn a_cut_after_every_record_gives_its_row_and_nothing_goes_out_twice() {
    let attempt = Uuid::from_u128(100);
    let delivery_resumed = Action::ResumeSession { session: SESSION };
    let reported = Action::ReportResult {
        completed: true,
        summary_file: "out-build.txt".to_owned(),
    };
    for (count, next, planned) in [
        (1, Next::StartFresh, None),
        (2, Next::StartFresh, None),
        (
            3,
            Next::LookForDelivery { delivery: DELIVERY },
            Some(Action::AskDelivery { delivery: DELIVERY }),
        ),
        (4, Next::ResumeSession, Some(delivery_resumed)),
        (
            5,
            Next::ReportResult {
                completed: true,
                summary_file: "out-build.txt".to_owned(),
            },
            Some(reported.clone()),
        ),
        (
            6,
            Next::ReportResult {
                completed: true,
                summary_file: "out-build.txt".to_owned(),
            },
            Some(reported),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        written(dir.path(), attempt, count);
        let records = CliJournal::open(dir.path(), attempt)
            .unwrap()
            .records()
            .unwrap();
        assert_eq!(recover(&records)[&CLI].next, next, "after {count}");
        let ground = FakeGround {
            transcript: Some(count == 4),
            ..FakeGround::default()
        };
        let plans = Case::new(dir.path(), &ground).run().await.unwrap();
        match planned {
            Some(action) => assert_eq!(only(plans), action, "after {count}"),
            None => assert!(matches!(only(plans), Action::StartFresh { .. })),
        }
    }
}

#[tokio::test]
async fn a_delivery_that_is_in_the_transcript_counts_as_seen_and_is_written_down() {
    let dir = tempfile::tempdir().unwrap();
    let attempt = Uuid::from_u128(100);
    written(dir.path(), attempt, 3);
    let ground = FakeGround {
        transcript: Some(true),
        ..FakeGround::default()
    };
    let plans = Case::new(dir.path(), &ground).run().await.unwrap();
    assert_eq!(only(plans), Action::ResumeSession { session: SESSION });
    let records = CliJournal::open(dir.path(), attempt)
        .unwrap()
        .records()
        .unwrap();
    assert_eq!(
        records.last().unwrap().fact,
        CliFact::PromptSeen { delivery: DELIVERY }
    );
    let again = Case::new(dir.path(), &ground).run().await.unwrap();
    assert_eq!(only(again), Action::ResumeSession { session: SESSION });
    assert_eq!(
        *ground.asked.lock().unwrap(),
        1,
        "the transcript is read once"
    );
}

#[tokio::test]
async fn a_delivery_that_is_not_in_the_transcript_asks_a_person_and_is_never_sent_unasked() {
    for transcript in [Some(false), None] {
        let dir = tempfile::tempdir().unwrap();
        written(dir.path(), Uuid::from_u128(100), 3);
        let ground = FakeGround {
            transcript,
            ..FakeGround::default()
        };
        let mut case = Case::new(dir.path(), &ground);
        assert_eq!(
            only(case.run().await.unwrap()),
            Action::AskDelivery { delivery: DELIVERY }
        );
        case.resend.insert(CLI);
        let again = only(case.run().await.unwrap());
        let Action::SendAgain { session, delivery } = again else {
            panic!("{again:?}");
        };
        assert_eq!(session, SESSION);
        assert_ne!(delivery, DELIVERY);
    }
}

#[tokio::test]
async fn a_leftover_with_the_recorded_pid_and_start_is_ended_first_and_a_reused_pid_is_not() {
    for (alive, ends) in [
        (vec![(42, BEGAN.to_owned())], vec![42]),
        (vec![(42, "Sat Dec 26 01:00:00 2026".to_owned())], vec![]),
        (vec![], vec![]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        written(dir.path(), Uuid::from_u128(100), 4);
        let ground = FakeGround {
            alive,
            ..FakeGround::default()
        };
        let plans = Case::new(dir.path(), &ground).run().await.unwrap();
        assert_eq!(only(plans), Action::ResumeSession { session: SESSION });
        assert_eq!(*ground.ended.lock().unwrap(), ends);
        let records = CliJournal::open(dir.path(), Uuid::from_u128(100))
            .unwrap()
            .records()
            .unwrap();
        assert_eq!(
            records.last().unwrap().fact,
            CliFact::Ended { end: CliEnd::Lost }
        );
        let recovered = recover(&records);
        assert_eq!(recovered[&CLI].next, Next::ResumeSession);
        assert_eq!(recovered[&CLI].leftover, None);
    }
}

#[tokio::test]
async fn nothing_goes_on_without_a_yes_or_with_an_approval_that_no_longer_fits() {
    let dir = tempfile::tempdir().unwrap();
    written(dir.path(), Uuid::from_u128(100), 4);
    let before = std::fs::read(journal_path(dir.path(), Uuid::from_u128(100))).unwrap();
    let ground = FakeGround {
        alive: vec![(42, BEGAN.to_owned())],
        ..FakeGround::default()
    };
    let mut case = Case::new(dir.path(), &ground);
    case.yes = false;
    assert!(matches!(case.run().await, Err(ResumeError::NoYes)));
    case.yes = true;
    for approved in [None, Some("digest-b")] {
        case.approved = approved;
        assert!(matches!(
            case.run().await,
            Err(ResumeError::ApprovalChanged)
        ));
    }
    assert!(ground.ended.lock().unwrap().is_empty());
    assert_eq!(*ground.asked.lock().unwrap(), 0);
    let after = std::fs::read(journal_path(dir.path(), Uuid::from_u128(100))).unwrap();
    assert_eq!(before, after);
}

#[tokio::test]
async fn a_cli_that_ended_without_a_result_is_reported_and_one_that_asked_for_nothing_starts_fresh()
{
    let dir = tempfile::tempdir().unwrap();
    let attempt = Uuid::from_u128(100);
    let mut journal = CliJournal::open(dir.path(), attempt).unwrap();
    for fact in facts().into_iter().take(4) {
        journal.record(CLI, fact).unwrap();
    }
    let end = CliEnd::Exited { code: 2 };
    journal
        .record(CLI, CliFact::Ended { end: end.clone() })
        .unwrap();
    let ground = FakeGround::default();
    let plans = Case::new(dir.path(), &ground).run().await.unwrap();
    assert_eq!(only(plans), Action::ReportEnd { end });
}

#[test]
fn a_journal_of_a_newer_version_is_refused_and_an_unknown_fact_asks_a_person() {
    let dir = tempfile::tempdir().unwrap();
    let attempt = Uuid::from_u128(100);
    written(dir.path(), attempt, 2);
    let path = journal_path(dir.path(), attempt);
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("\"version\":1", "\"version\":2")).unwrap();
    let refused = CliJournal::open(dir.path(), attempt).err().unwrap();
    assert!(refused.to_string().contains("newer busfactory"));
    assert_eq!(
        std::fs::read_to_string(&path)
            .unwrap()
            .matches("\"version\":2")
            .count(),
        2
    );
}

#[tokio::test]
async fn resume_refuses_a_journal_of_a_newer_version() {
    let dir = tempfile::tempdir().unwrap();
    let attempt = Uuid::from_u128(100);
    written(dir.path(), attempt, 2);
    let path = journal_path(dir.path(), attempt);
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, text.replace("\"version\":1", "\"version\":2")).unwrap();
    let ground = FakeGround::default();
    assert!(matches!(
        Case::new(dir.path(), &ground).run().await,
        Err(ResumeError::Journal(_))
    ));
}

#[tokio::test]
async fn an_unknown_fact_of_this_version_asks_a_person() {
    let dir = tempfile::tempdir().unwrap();
    let attempt = Uuid::from_u128(100);
    written(dir.path(), attempt, 2);
    let path = journal_path(dir.path(), attempt);
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str(&format!(
        "{{\"version\":1,\"seq\":3,\"at_unix_ms\":3,\"cli\":\"{CLI}\",\"fact\":\"moved\"}}\n"
    ));
    std::fs::write(&path, text).unwrap();
    let ground = FakeGround::default();
    assert_eq!(
        only(Case::new(dir.path(), &ground).run().await.unwrap()),
        Action::AskPerson
    );
}

#[test]
fn the_schedulers_journal_is_read_by_an_older_build_beside_the_cli_journal() {
    let text = "name = \"one-read\"\ndescription = \"x\"\n\n[[stop]]\nid = \"a\"\ndriver = \"explore\"\nrequires = [\"repo_read\"]\nprompt = \"Look: {{input}}\"\n";
    let scratch = tempfile::tempdir().unwrap();
    let drivers = discover(None, scratch.path(), None, &[], &[])
        .unwrap()
        .drivers;
    let route = Route::parse("t", text).unwrap();
    let plan = compile(&route, text, &drivers, &Redactor::new()).unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut run = Run::create(root.path(), &plan).unwrap();
    run.apply(Input::Advance).unwrap();
    let (journey, attempt) = (run.journey_id(), run.attempt_id());
    let dir = root.path().join(journey.to_string());
    let before = std::fs::read(dir.join(format!("{attempt}.jsonl"))).unwrap();
    drop(run);
    let mut cli = CliJournal::open(&dir, attempt).unwrap();
    cli.record(CLI, facts().remove(0)).unwrap();
    assert_eq!(attempts(root.path(), journey).unwrap(), [attempt]);
    assert_eq!(
        std::fs::read(dir.join(format!("{attempt}.jsonl"))).unwrap(),
        before
    );
    Run::open(root.path(), journey).unwrap();
}

#[tokio::test]
async fn issue_800_a_second_crash_at_any_point_of_going_on_never_asks_or_sends_the_task_again() {
    let second = Uuid::from_u128(2);
    let said_go_on = Uuid::from_u128(4);
    let going_on = [
        CliFact::Starting {
            stop: "build".to_owned(),
            attempt: 1,
            account: "claude".to_owned(),
            session: SESSION,
            cwd: PathBuf::from("/repo"),
            replaces: Some(CLI),
        },
        CliFact::Started {
            pid: 43,
            began: BEGAN.to_owned(),
        },
        CliFact::PromptSending {
            delivery: said_go_on,
            sha256: "01".to_owned(),
        },
        CliFact::PromptSeen {
            delivery: said_go_on,
        },
    ];
    for cut in 0..=going_on.len() {
        let dir = tempfile::tempdir().unwrap();
        let attempt = Uuid::from_u128(100);
        written(dir.path(), attempt, 4);
        let mut journal = CliJournal::open(dir.path(), attempt).unwrap();
        for fact in going_on.iter().take(cut).cloned() {
            journal.record(second, fact).unwrap();
        }
        let ground = FakeGround {
            transcript: Some(false),
            ..FakeGround::default()
        };
        let mut case = Case::new(dir.path(), &ground);
        case.resend.insert(second);
        let plans = case.run().await.unwrap();
        assert_eq!(
            only(plans),
            Action::ResumeSession { session: SESSION },
            "cut after {cut}"
        );
    }
}
