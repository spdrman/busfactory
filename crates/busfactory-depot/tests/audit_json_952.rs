use busfactory_depot::audit::Entry;
use busfactory_depot::commands::audit_view;
use serde_json::json;

fn row(at_ms: u64, kind: &str) -> Entry {
    Entry {
        at_ms,
        actor: "coordinator".into(),
        kind: kind.into(),
        subject: "subject".into(),
        detail: json!({}),
    }
}

fn journal() -> Vec<Entry> {
    vec![
        row(1, "start"),
        row(2, "job_launch"),
        row(3, "job_stop"),
        row(4, "quarantine"),
    ]
}

#[test]
fn json_keeps_every_row_when_no_kind_is_given_952() {
    let (shown, hidden) = audit_view(journal(), &[], false, true);
    assert_eq!(shown.len(), 4);
    assert_eq!(hidden, 0);
}

#[test]
fn json_with_a_kind_shows_only_that_kind_952() {
    let (shown, hidden) = audit_view(journal(), &["job_stop".to_string()], false, true);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].kind, "job_stop");
    assert_eq!(hidden, 0);
}

#[test]
fn the_text_listing_still_hides_the_job_rows_952() {
    let (shown, hidden) = audit_view(journal(), &[], false, false);
    assert_eq!(shown.len(), 2);
    assert_eq!(hidden, 2);
}
