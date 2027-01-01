use std::collections::BTreeSet;

use busfactory_rigyard_cli::exit::TABLE;

fn csv() -> Vec<Vec<String>> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/rigyard/ry-13/exit-codes.csv"
    );
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .skip(1)
        .map(|l| l.split(',').map(str::to_owned).collect())
        .collect()
}

#[test]
fn the_documented_range_is_the_table_in_the_code_865() {
    let rows = csv();
    assert_eq!(rows.len(), 14);
    assert_eq!(TABLE.len(), rows.len());
    for (row, (code, name, meaning)) in rows.iter().zip(TABLE) {
        assert_eq!(row[0], code.to_string());
        assert_eq!(row[1], *name);
        assert_eq!(row[2], *meaning);
    }
}

#[test]
fn rigyards_codes_stay_clear_of_depots_and_of_ordinary_exits_865() {
    let codes: BTreeSet<u8> = TABLE.iter().map(|(c, _, _)| *c).collect();
    assert_eq!(codes.len(), TABLE.len(), "codes are unique");
    let names: BTreeSet<&str> = TABLE.iter().map(|(_, n, _)| *n).collect();
    assert_eq!(names.len(), TABLE.len(), "names are unique");
    for code in codes {
        assert!((220..=239).contains(&code), "{code} is outside 220 to 239");
        assert!(!(201..=212).contains(&code), "{code} is a Depot code");
    }
}

#[test]
fn a_stated_depot_equivalent_is_a_real_depot_code_865() {
    let mut named = 0;
    for row in csv() {
        if row[3] == "-" {
            continue;
        }
        let depot: u8 = row[3].split(' ').next().unwrap().parse().unwrap();
        assert!((201..=212).contains(&depot), "{row:?}");
        named += 1;
    }
    assert_eq!(named, 8);
}
