//! #422: one job on the depot screen. Its output as it comes, pause and resume, picking up where it
//! was after a lost connection, bounded and cleaned output, and cancel and retry behind a question.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use busfactory_core::*;
use busfactory_depot_core::client::DepotClient;
use busfactory_depot_core::config::{DepotConfig, JobSpec};
use busfactory_depot_core::fake_client::FakeClient;
use busfactory_depot_core::report::LogStream;
use busfactory_depot_core::{JobId, JobOutcome, JobState, OomEvidence, OutcomeKind};
use busfactory_tui::app::{terminal_events, CtrlC};
use busfactory_tui::depot::{spawn, Effect, Link, Update};
use busfactory_tui::depot_detail::MAX_LINES;
use busfactory_tui::Theme;
use common::*;
use crossterm::event::{Event, KeyCode as K, KeyEvent, KeyModifiers};

/// The dashboard on the depot screen with a real I/O task over a fake pool, driven by terminal
/// events the way the loop drives it.
struct Screen {
    rt: tokio::runtime::Runtime,
    client: Arc<FakeClient>,
    link: Link,
    r: Rig,
    ctrl_c: CtrlC,
}

impl Screen {
    fn new(size: (u16, u16)) -> Self {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        let client = Arc::new(FakeClient::default());
        let link = {
            let _in = rt.enter();
            spawn(client.clone(), Duration::from_secs(2))
        };
        let mut r = Rig::new(session(), size, Theme::recording());
        r.type_text("/depot");
        r.key(K::Enter);
        Self {
            rt,
            client,
            link,
            r,
            ctrl_c: CtrlC::default(),
        }
    }

    fn submit(&self, argv: &[&str]) -> JobId {
        let request = DepotConfig::default()
            .request(JobSpec {
                argv: argv.iter().map(|a| (*a).to_owned()).collect(),
                profile: Some("unit-test".into()),
                ..JobSpec::default()
            })
            .unwrap();
        self.rt
            .block_on(self.client.submit(&request))
            .unwrap()
            .job_id
    }

    fn running(&self, job: JobId) {
        for s in [JobState::Submitted, JobState::Starting, JobState::Running] {
            self.client.set_state(job, s, None).unwrap();
        }
    }

    fn state(&self, job: JobId) -> JobState {
        self.rt.block_on(self.client.status(job)).unwrap().state
    }

    fn attempt(&self, job: JobId) -> u32 {
        self.rt
            .block_on(self.client.status(job))
            .unwrap()
            .attempt
            .number
    }

    /// Lets the I/O task run until it has nothing left to say, for a couple of refreshes.
    fn pump(&mut self) {
        self.link
            .set_open(modal(&self.r).as_deref() == Some("depot"));
        let (link, ui) = (&mut self.link, &mut self.r.ui);
        self.rt.block_on(async {
            for _ in 0..12 {
                let Ok(Some(u)) =
                    tokio::time::timeout(Duration::from_secs(3), link.updates.recv()).await
                else {
                    break;
                };
                ui.depot.apply(u);
            }
        });
        self.r.settle();
    }

    /// A key through the loop's own event handling; what it asked of the I/O task is passed on.
    fn press(&mut self, code: K) -> Vec<Effect> {
        let r = &mut self.r;
        let mut step = |app: &mut App<busfactory_graph::mini::MiniGraph>, m: Msg| app.step(m);
        let ev = Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        let done = terminal_events(
            vec![ev],
            &mut r.app,
            &mut r.ui,
            &mut r.input,
            &mut self.ctrl_c,
            true,
            Instant::now(),
            &mut step,
        )
        .unwrap();
        for e in &done.depot {
            self.link.send(*e);
        }
        r.settle();
        done.depot
    }

    fn open_job(&mut self) {
        self.pump();
        self.press(K::Enter);
        self.pump();
        assert!(self.r.ui.depot.detail().is_some(), "{}", self.r.text());
    }

    fn text(&self) -> String {
        self.r.text()
    }
}

#[test]
fn a_live_job_follows_pauses_and_resumes() {
    let mut s = Screen::new((100, 30));
    let job = s.submit(&["cargo", "test"]);
    s.running(job);
    for n in 0..60 {
        s.client
            .push_log(job, LogStream::Stdout, &format!("line {n}\n"))
            .unwrap();
    }
    s.open_job();
    assert!(
        s.text().contains("line 59") && s.text().contains("following"),
        "{}",
        s.text()
    );

    s.press(K::Char(' '));
    s.press(K::PageUp);
    s.client
        .push_log(job, LogStream::Stderr, "later warning\n")
        .unwrap();
    s.pump();
    let text = s.text();
    assert!(
        text.contains("PAUSED") && !text.contains("later warning"),
        "{text}"
    );

    s.press(K::Char(' '));
    assert!(
        s.text().contains("! later warning"),
        "stderr has a mark:\n{}",
        s.text()
    );
}

#[test]
fn a_lost_connection_keeps_the_output_and_resumes_at_the_cursor() {
    let mut s = Screen::new((100, 30));
    let job = s.submit(&["make"]);
    s.running(job);
    s.client
        .push_log(job, LogStream::Stdout, "before the cut\n")
        .unwrap();
    s.open_job();
    s.client.set_unavailable(true);
    s.pump();
    let text = s.text();
    assert!(
        text.contains("DISCONNECTED") && text.contains("before the cut"),
        "{text}"
    );

    s.client.set_unavailable(false);
    s.client
        .push_log(job, LogStream::Stdout, "after the cut\n")
        .unwrap();
    s.pump();
    let text = s.text();
    assert!(!text.contains("DISCONNECTED"), "{text}");
    assert_eq!(text.matches("before the cut").count(), 1, "{text}");
    assert_eq!(s.r.ui.depot.detail().unwrap().len(), 2, "{text}");
}

#[test]
fn a_finished_job_shows_its_result_output_and_artifacts() {
    let mut s = Screen::new((100, 30));
    let job = s.submit(&["cargo", "build"]);
    s.running(job);
    s.client
        .push_log(job, LogStream::Stdout, "Finished\n")
        .unwrap();
    s.client.add_artifact(job, "target/app", b"binary").unwrap();
    s.client
        .set_outcome(
            job,
            JobOutcome {
                outcome: OutcomeKind::CommandFailed,
                command_exit_code: Some(101),
                error_code: None,
                message: None,
                oom: OomEvidence::None,
            },
        )
        .unwrap();
    s.client.set_state(job, JobState::Collecting, None).unwrap();
    s.client
        .set_state(job, JobState::Failed, Some("exit status 101"))
        .unwrap();
    s.open_job();
    let text = s.text();
    for want in [
        "failed",
        "exit code 101",
        "Finished",
        "end of output",
        "artifacts(1)",
    ] {
        assert!(text.contains(want), "{want:?}:\n{text}");
    }
    s.press(K::Char('a'));
    let text = s.text();
    assert!(
        text.contains("target/app") && text.contains("6B") && text.contains("sha256 "),
        "{text}"
    );
}

#[test]
fn cancel_asks_first_and_only_y_says_yes() {
    let mut s = Screen::new((100, 30));
    let job = s.submit(&["sleep", "600"]);
    s.running(job);
    s.open_job();
    assert!(s.press(K::Char('c')).is_empty());
    assert!(s.text().contains("cancel job"), "{}", s.text());
    for k in [K::Enter, K::Char('c'), K::Char('a')] {
        assert!(s.press(k).is_empty(), "{k:?} is not yes");
    }
    assert!(s.press(K::Char('n')).is_empty());
    s.pump();
    assert_eq!(s.state(job), JobState::Running);

    s.press(K::Char('c'));
    assert_eq!(s.press(K::Char('y')), [Effect::Cancel(job)]);
    s.pump();
    assert_eq!(s.state(job), JobState::CancelRequested);
    assert!(
        s.text()
            .contains("cancel asked, the job is cancel_requested"),
        "{}",
        s.text()
    );
}

#[test]
fn nothing_is_done_when_the_job_changed_under_the_question_or_nothing_is_selected() {
    let mut s = Screen::new((100, 30));
    let job = s.submit(&["true"]);
    s.running(job);
    s.open_job();
    s.press(K::Char('c'));
    s.client.set_state(job, JobState::Collecting, None).unwrap();
    s.client.set_state(job, JobState::Succeeded, None).unwrap();
    s.pump();
    assert!(s.press(K::Char('y')).is_empty());
    assert!(
        s.text().contains("changed while you were asked"),
        "{}",
        s.text()
    );
    s.press(K::Char('c'));
    assert!(s.text().contains("nothing to cancel"), "{}", s.text());

    // From the list, with the selected job filtered away, there is nothing to open or act on.
    s.press(K::Esc);
    for k in [K::Char('/'), K::Char('z'), K::Char('z'), K::Enter] {
        s.press(k);
    }
    for k in [K::Enter, K::Char('c'), K::Char('R'), K::Char('y')] {
        assert!(s.press(k).is_empty(), "{k:?}");
    }
    assert!(s.r.ui.depot.detail().is_none());
}

#[test]
fn retry_of_an_unknown_outcome_needs_the_acknowledgement() {
    let mut s = Screen::new((100, 30));
    let job = s.submit(&["make", "deploy"]);
    s.running(job);
    s.client
        .push_log(job, LogStream::Stdout, "first attempt\n")
        .unwrap();
    s.client
        .set_state(job, JobState::OutcomeUnknown, Some("worker lost"))
        .unwrap();
    s.open_job();
    s.press(K::Char('R'));
    assert!(s.text().contains("outcome unknown"), "{}", s.text());
    assert!(
        s.press(K::Char('y')).is_empty(),
        "y alone does not accept it"
    );
    assert_eq!(s.press(K::Char('a')), [Effect::Retry(job, true)]);
    s.pump();
    assert_eq!(s.attempt(job), 2);
    let text = s.text();
    assert!(
        text.contains("attempt 2") && !text.contains("first attempt"),
        "the output starts over:\n{text}"
    );
}

#[test]
fn leaving_never_cancels() {
    let mut s = Screen::new((100, 30));
    let job = s.submit(&["sleep", "600"]);
    s.running(job);
    s.open_job();
    s.press(K::Char('c'));
    // Esc drops the question, leaves the job view, then the screen.
    for _ in 0..3 {
        s.press(K::Esc);
        s.pump();
    }
    assert_eq!(modal(&s.r), None);
    assert_eq!(s.state(job), JobState::Running);
}

#[test]
fn job_output_cannot_drive_the_terminal_and_the_buffer_is_bounded() {
    let mut s = Screen::new((100, 30));
    let job = s.submit(&["noisy"]);
    s.running(job);
    for n in 0..(MAX_LINES + 100) {
        s.client
            .push_log(job, LogStream::Stdout, &format!("n{n}\n"))
            .unwrap();
    }
    // An escape cut in half by the chunking, an OSC title, a progress bar and a bidi override.
    for part in [
        "red \u{1b}[3",
        "1mtext\u{1b}]0;pwned\u{7}\n",
        "10%\r99%\n",
        "a\u{202e}b\u{7}\n",
    ] {
        s.client.push_log(job, LogStream::Stdout, part).unwrap();
    }
    s.open_job();
    for _ in 0..8 {
        s.pump();
    }
    let text = s.text();
    assert_eq!(s.r.ui.depot.detail().unwrap().len(), MAX_LINES, "{text}");
    assert!(text.contains("older lines not kept"), "{text}");
    assert!(
        !text.chars().any(|c| c.is_control() && c != '\n'),
        "{text:?}"
    );
    assert!(
        text.contains("red text") && !text.contains("pwned") && !text.contains("[31m"),
        "{text}"
    );
    assert!(text.contains("99%") && !text.contains("10%"), "{text}");
    assert!(
        !text.contains('\u{202e}') && text.contains("a\\u{202e}b"),
        "{text}"
    );
}

#[test]
fn a_late_answer_to_an_earlier_look_is_ignored() {
    let mut s = Screen::new((100, 30));
    let job = s.submit(&["true"]);
    s.open_job();
    let generation = s.r.ui.depot.detail().unwrap().generation;
    s.r.ui.depot.apply(Update::Job {
        job,
        generation: generation + 1,
        result: Err(busfactory_depot_core::DepotError::new(
            busfactory_depot_core::ErrorCode::Internal,
            "stale",
        )),
    });
    assert!(s.r.ui.depot.detail().unwrap().error().is_none());
}

#[test]
fn the_job_view_at_80x24_and_narrow() {
    for (size, name) in [
        ((80, 24), "depot_422_80x24"),
        ((50, 20), "depot_422_narrow"),
    ] {
        let mut s = Screen::new(size);
        let job = s.submit(&["cargo", "test", "--workspace"]);
        s.running(job);
        s.client
            .push_log(job, LogStream::Stdout, "running 3 tests\ntest a ... ok\n")
            .unwrap();
        s.client
            .push_log(job, LogStream::Stderr, "warning: unused\n")
            .unwrap();
        s.open_job();
        // The fake's ids and clock are not fixed; blank what moves.
        let id = busfactory_tui::depot::short_id(job);
        let frame = s.text().replace(&id, "########");
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/snapshots");
        busfactory_testkit::tui::check_snapshot(dir, name, ".txt", &frame);
    }
}
