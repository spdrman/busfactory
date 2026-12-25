//! #495: `session_transcript` returns the last `limit` log rows (100 without it, newest last), only
//! those at or after `since`, and plain JSON rows without the graph's own tags.

mod common;

use busfactory_core::remote::{Ask, Remote};
use busfactory_tui::{remote, Theme};
use common::*;
use serde_json::Value as Json;

fn rig(rows: u64) -> Rig {
    let mut app = session();
    // The session starts with a row or two of its own; these tests count only theirs.
    app.store.log_clear();
    for i in 0..rows {
        log_row(&mut app, 1000 + i, "mcp", &format!("row {i}"), vec![]);
    }
    Rig::new(app, (120, 40), Theme::recording())
}

fn read(r: &mut Rig, limit: Option<usize>, since: Option<i64>) -> Json {
    let (tx, mut rx) = tokio::sync::oneshot::channel();
    let event = Remote::Call {
        client: "editor".into(),
        ask: Ask::Transcript {
            shift: None,
            limit,
            since,
        },
        reply: tx,
    };
    remote::handle(&mut r.app, &mut r.ui, event, false, &mut |app, m| {
        app.step(m)
    })
    .unwrap();
    r.settle();
    rx.try_recv()
        .expect("answered at once")
        .expect("a transcript")
}

fn texts(out: &Json) -> Vec<String> {
    out["log"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["text"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn j495_150_rows_with_no_arguments_return_the_last_100_newest_last() {
    let mut r = rig(150);
    let out = read(&mut r, None, None);
    let got = texts(&out);
    assert_eq!(got.len(), 100, "{out}");
    assert_eq!(got.first().unwrap(), "row 50");
    assert_eq!(got.last().unwrap(), "row 149");
}

#[test]
fn j495_limit_returns_that_many_of_the_newest_rows() {
    let mut r = rig(150);
    let got = texts(&read(&mut r, Some(3), None));
    assert_eq!(got, ["row 147", "row 148", "row 149"]);
    // More than there are is every row there is.
    assert_eq!(texts(&read(&mut r, Some(500), None)).len(), 150);
}

#[test]
fn j495_since_keeps_only_the_rows_at_or_after_it() {
    let mut r = rig(150);
    let got = texts(&read(&mut r, None, Some(1000 + 145)));
    assert_eq!(got, ["row 145", "row 146", "row 147", "row 148", "row 149"]);
    // With a limit as well, the limit takes the newest of those.
    let got = texts(&read(&mut r, Some(2), Some(1000 + 145)));
    assert_eq!(got, ["row 148", "row 149"]);
    assert!(texts(&read(&mut r, None, Some(99_999))).is_empty());
}

#[test]
fn j495_rows_are_plain_json_with_no_graph_tags() {
    let mut r = rig(3);
    let out = read(&mut r, None, None);
    let shown = out["log"].to_string();
    for tag in ["\"Str\"", "\"I64\"", "\"Map\"", "\"Null\"", "\"List\""] {
        assert!(!shown.contains(tag), "{tag} in {shown}");
    }
    let row = &out["log"][2];
    assert_eq!(row["at"], 1002, "{row}");
    assert_eq!(row["actor"], "mcp", "{row}");
    assert_eq!(row["text"], "row 2", "{row}");
}
