use std::collections::BTreeSet;

use busfactory_rigyard_offrig::guard::Rejection;
use busfactory_rigyard_offrig::store::Refusal;

const PATHS: &str = include_str!("../../../docs/rigyard/ry-09/rejected-paths.csv");
const SOURCES: [&str; 3] = [
    include_str!("guard_861.rs"),
    include_str!("store_861.rs"),
    include_str!("experiments_861.rs"),
];

fn rows() -> Vec<Vec<&'static str>> {
    PATHS
        .lines()
        .skip(1)
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.split(',').collect())
        .collect()
}

#[test]
fn the_header_names_the_six_columns() {
    assert_eq!(
        PATHS.lines().next().unwrap(),
        "kind,name,path,why,test,upstream_change"
    );
}

#[test]
fn every_row_has_six_fields_and_no_empty_one() {
    for row in rows() {
        assert_eq!(row.len(), 6, "{row:?}");
        assert!(row.iter().all(|field| !field.trim().is_empty()), "{row:?}");
    }
}

#[test]
fn the_argv_rows_are_exactly_the_closed_list_of_the_guard() {
    let listed: BTreeSet<&str> = rows()
        .into_iter()
        .filter(|row| row[0] == "argv")
        .map(|row| row[1])
        .collect();
    let coded: BTreeSet<&str> = Rejection::ALL.iter().map(|r| r.name()).collect();
    assert_eq!(listed, coded);
}

#[test]
fn the_start_rows_are_exactly_the_refusals_of_the_store() {
    let listed: BTreeSet<&str> = rows()
        .into_iter()
        .filter(|row| row[0] == "start")
        .map(|row| row[1])
        .collect();
    let coded: BTreeSet<&str> = Refusal::ALL.iter().map(|r| r.name()).collect();
    assert_eq!(listed, coded);
}

#[test]
fn a_row_has_one_name_once() {
    let mut names: Vec<(&str, &str)> = rows().into_iter().map(|row| (row[0], row[1])).collect();
    let before = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), before);
}

#[test]
fn every_row_names_a_test_that_exists() {
    for row in rows() {
        let test = row[4];
        let found = SOURCES.iter().any(|source| {
            let squeezed: String = source.split_whitespace().collect();
            squeezed.contains(&format!("fn{test}("))
                || squeezed.contains(&format!("rejects!({test},"))
        });
        assert!(
            found,
            "{} names the test {test}, which does not exist",
            row[1]
        );
    }
}

#[test]
fn every_row_says_which_upstream_change_would_open_it() {
    for row in rows() {
        assert!(
            ["run_id", "status_by_id", "kill_by_id", "none_needed"]
                .iter()
                .any(|word| row[5].contains(word)),
            "{row:?}"
        );
    }
}
