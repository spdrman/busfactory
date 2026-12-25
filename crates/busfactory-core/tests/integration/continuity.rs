//! 10 section 4, bullet 11: `session_end` writes a transfer with the outcome, extracts
//! learnings, indexes them, and `recall` finds them. The binary does the same steps in
//! `crates/busfactory/src/continuity.rs`; this test strings the core functions together the same way
//! and then starts a second session on the result.

use std::sync::Arc;
use std::time::SystemTime;

use busfactory_core::config::Config;
use busfactory_core::continuity::recall::MemoryIndex;
use busfactory_core::continuity::transfer::{self, Front, Transfer};
use busfactory_core::continuity::{learn, memory, Layout};
use busfactory_core::persist::index::Index;
use busfactory_core::persist::time::date;
use busfactory_core::tools::Bash;
use busfactory_core::*;
use busfactory_provider::fake::{FakeProvider, Step};
use busfactory_provider::StopReason;
use busfactory_testkit::fake_credential;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::rig::{path_env, script};
use crate::solo::{bypass, Solo};

const LEARNINGS: &str = r#"[{"type":"working_solution","confidence":"high","content":"Run the failing test alone first to see the real error"},{"type":"fact","confidence":"medium","content":"Refresh tokens rotate on every use"},{"type":"gossip","confidence":"high","content":"dropped"}]"#;

#[tokio::test]
async fn session_end_writes_a_transfer_with_the_outcome_extracts_learnings_and_recall_finds_them() {
    let s = Solo::new();
    let layout = Layout::new(&s.dir, &Config::default(), &s.xdg.paths.data, Some("auth")).unwrap();
    let redactor = Redactor::new();

    // The session: the lead keeps the logbook up to date through the tool, as a shift does.
    let bash = Arc::new(Bash::new(20, vec![], path_env(), s.dir.clone(), "s".into()));
    let mut registry = ToolRegistry::standard(bash);
    registry.register(Arc::new(LogbookUpdate::new(
        layout.clone(),
        redactor.clone(),
    )));
    let tools = Arc::new(ToolExecutor::new(registry));
    let lead = script([
        Step::ToolCall {
            name: "logbook_update".into(),
            input: json!({"section": "Goal", "text": "Move auth to middleware"}),
        },
        Step::ToolCall {
            name: "logbook_update".into(),
            input: json!({"section": "In Progress", "text": "run the migration\nadd a test"}),
        },
        Step::Stop(StopReason::ToolUse),
        Step::Text("The logbook is up to date.".into()),
    ]);
    let done = s.go(lead, bypass("lead"), |_, d| d.tools = tools).await;
    let result = done.finished();
    assert_eq!(result.status, ShiftStatus::Completed);
    let saved = busfactory_core::run::transcript::load(
        &s.xdg
            .paths
            .state
            .join(format!("runs/{}/conversation.jsonl", result.shift_id)),
    )
    .unwrap();

    // session_end, first half: the transfer, built from the logbook and the conversation.
    let logbook = busfactory_core::continuity::logbook::read(&layout).unwrap();
    let mut body =
        serde_json::Value::Object(transfer::summarise(logbook.as_ref(), Some(&saved.conv)));
    redactor.redact_json(&mut body);
    let now = SystemTime::now();
    let front = Front {
        session: &layout.topic,
        date: &date(now),
        status: transfer::status_of(result.status),
        outcome: Some("PARTIAL_PLUS"),
    };
    let h = Transfer::build(&front, body.as_object().unwrap()).unwrap();
    let path = transfer::write(&layout, &h, false, now).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    for want in [
        "session: auth\n",
        "outcome: PARTIAL_PLUS\n",
        "goal: Move auth to middleware\n",
        "now: run the migration\n",
    ] {
        assert!(text.contains(want), "{want}: {text}");
    }
    assert_eq!(
        Transfer::parse(&text).unwrap().to_json()["next"],
        json!(["add a test"])
    );

    // Second half: one model call for the learnings, the invalid one dropped, then the index.
    let extractor = ModelCompactor {
        provider: Arc::new(FakeProvider::new(script([
            Step::Text(LEARNINGS.into()),
            Step::Stop(StopReason::EndTurn),
        ]))),
        creds: Arc::new(fake_credential()),
        model: ModelId("fake-small".into()),
        transfer: None,
    };
    let found = extractor
        .extract(&saved.conv, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(found.len(), 2);
    let file = memory::scope_dir(MemoryScope::User, "lead", &layout.project, &layout.data)
        .join("LEARNINGS.md");
    learn::append(
        &file,
        &found,
        &format!("{} session s1", date(now)),
        &redactor,
    )
    .unwrap();
    let mut index = Index::open(&layout.index()).unwrap();
    index.sync(&layout).unwrap();

    let hits = index.recall(&layout, "failing test", 3).unwrap();
    assert!(
        hits[0].path.ends_with("driver-memory/lead/LEARNINGS.md"),
        "{hits:?}"
    );
    assert!(hits[0].snippet.contains("[failing]"), "{hits:?}");
    assert!(!std::fs::read_to_string(&file).unwrap().contains("dropped"));

    // The next session's lead is shown the transfer of the topic.
    let newest =
        transfer::latest(&layout.transfers(), Some("auth")).expect("a transfer to resume from");
    let shown = transfer::context(&newest).unwrap();
    assert!(
        shown.contains("Move auth to middleware") && shown.contains("run the migration"),
        "{shown}"
    );
}
