use std::collections::BTreeSet;

use busfactory_rigyard_offrig::dispatch::Unsupported;
use busfactory_rigyard_offrig::guard::Rejection;

const COMBINATIONS: &str = include_str!("../../../docs/rigyard/ry-11/rejected-combinations.csv");
const SOURCES: [&str; 7] = [
    include_str!("unsupported_863.rs"),
    include_str!("pin_863.rs"),
    include_str!("dispatch_863.rs"),
    include_str!("restart_863.rs"),
    include_str!("reservation_863.rs"),
    include_str!("guard_861.rs"),
    include_str!("staging_863.rs"),
];

fn rows() -> Vec<Vec<&'static str>> {
    COMBINATIONS
        .lines()
        .skip(1)
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.split(',').collect())
        .collect()
}

#[test]
fn the_header_names_the_five_columns() {
    assert_eq!(
        COMBINATIONS.lines().next().unwrap(),
        "kind,name,combination,why,test"
    );
}

#[test]
fn every_row_has_five_fields_and_no_empty_one() {
    for row in rows() {
        assert_eq!(row.len(), 5, "{row:?}");
        assert!(row.iter().all(|field| !field.trim().is_empty()), "{row:?}");
    }
}

#[test]
fn the_adapter_rows_are_exactly_the_closed_list_of_the_adapter() {
    let listed: BTreeSet<&str> = rows()
        .into_iter()
        .filter(|row| row[0] != "argv")
        .map(|row| row[1])
        .collect();
    let coded: BTreeSet<&str> = Unsupported::ALL.iter().map(|r| r.name()).collect();
    assert_eq!(listed, coded);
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
fn every_adapter_name_is_a_lowercase_word_with_a_reason() {
    for reason in Unsupported::ALL {
        assert!(reason
            .name()
            .chars()
            .all(|c| c.is_ascii_lowercase() || c == '_'));
        assert!(reason.reason().len() > 20, "{}", reason.name());
    }
}
