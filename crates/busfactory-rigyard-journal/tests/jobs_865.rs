mod common;

use busfactory_rigyard_journal::Journal;
use common::*;

#[test]
fn jobs_come_back_newest_first_and_ties_keep_the_later_submission_first_865() {
    let dir = tempfile::tempdir().unwrap();
    let mut journal = Journal::open(&dir.path().join("journal.sqlite")).unwrap();
    assert!(journal.jobs().unwrap().is_empty());
    let mut older = job_with("a", 1);
    older.submitted_ms = 1_000;
    let mut newer = job_with("b", 2);
    newer.submitted_ms = 3_000;
    let mut tied = job_with("c", 3);
    tied.submitted_ms = 3_000;
    let mut oldest = job_with("d", 4);
    oldest.submitted_ms = 500;
    for job in [&older, &newer, &tied, &oldest] {
        journal.submit(job).unwrap();
    }
    assert_eq!(
        journal.jobs().unwrap(),
        vec![tied.job_id, newer.job_id, older.job_id, oldest.job_id]
    );
}
