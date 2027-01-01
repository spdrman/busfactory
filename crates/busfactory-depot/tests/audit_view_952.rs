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
        row(5, "job_launch"),
        row(6, "job_stop"),
        row(7, "driver_change"),
    ]
}

fn kinds(entries: &[Entry]) -> Vec<&str> {
    entries.iter().map(|e| e.kind.as_str()).collect()
}

#[test]
fn the_default_listing_hides_job_launch_and_job_stop_952() {
    let (shown, hidden) = audit_view(journal(), &[], false, false);
    assert_eq!(kinds(&shown), ["start", "quarantine", "driver_change"]);
    assert_eq!(hidden, 4);
}

#[test]
fn a_kind_filter_shows_only_that_kind_952() {
    let (shown, hidden) = audit_view(journal(), &["job_launch".to_string()], false, false);
    assert_eq!(kinds(&shown), ["job_launch", "job_launch"]);
    assert_eq!(hidden, 0);
}

#[test]
fn the_kind_filter_repeats_952() {
    let both = ["job_launch".to_string(), "quarantine".to_string()];
    let (shown, hidden) = audit_view(journal(), &both, false, false);
    assert_eq!(kinds(&shown), ["job_launch", "quarantine", "job_launch"]);
    assert_eq!(hidden, 0);
}

#[test]
fn all_shows_every_row_and_hides_none_952() {
    let (shown, hidden) = audit_view(journal(), &[], true, false);
    assert_eq!(shown.len(), 7);
    assert_eq!(hidden, 0);
}

#[test]
fn a_journal_without_job_rows_hides_nothing_952() {
    let plain = vec![row(1, "start"), row(2, "quarantine")];
    let (shown, hidden) = audit_view(plain, &[], false, false);
    assert_eq!(shown.len(), 2);
    assert_eq!(hidden, 0);
}
