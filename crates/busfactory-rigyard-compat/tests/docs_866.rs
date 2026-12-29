use std::fs;
use std::path::PathBuf;

use busfactory_rigyard_wf::install;

const LINES: [&str; 36] = [
    "L01", "L02", "L03", "L04", "L05", "L06a", "L06b", "L07a", "L07b", "L08", "L09", "L10", "L11",
    "L12", "L13", "L14", "L15", "L16", "L17", "L18", "L19", "L20", "L21", "L22", "L24", "L25a",
    "L25b", "L25c", "L25d", "T01", "T02", "S01", "S02", "S03", "G01", "G02",
];

fn docs() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/rigyard/ry-14")
}

fn rows(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let (mut row, mut field, mut quoted) = (Vec::new(), String::new(), false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            ('"', _) => quoted = !quoted,
            (',', false) => row.push(std::mem::take(&mut field)),
            ('\n', false) => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            _ => field.push(c),
        }
    }
    rows
}

#[test]
fn every_line_of_gate_l_has_a_native_result_a_rigyard_result_a_verdict_and_evidence_866() {
    let text = fs::read_to_string(docs().join("matrix.csv")).expect("matrix.csv is missing");
    let all = rows(&text);
    assert_eq!(
        all[0],
        ["id", "line", "native", "rigyard", "verdict", "evidence"]
    );
    for id in LINES {
        let row = all
            .iter()
            .find(|row| row[0] == id)
            .unwrap_or_else(|| panic!("no row for {id}"));
        assert_eq!(row.len(), 6, "{id}");
        for (n, name) in ["line", "native", "rigyard", "evidence"].iter().enumerate() {
            let at = [1, 2, 3, 5][n];
            assert!(!row[at].trim().is_empty(), "{id}: {name} is empty");
        }
        assert!(
            ["PASS", "UNPROVEN", "GAP"].contains(&row[4].as_str()),
            "{id}: verdict {}",
            row[4]
        );
    }
    let get = |id: &str| all.iter().find(|row| row[0] == id).unwrap().clone();
    for id in ["T01", "T02"] {
        let row = get(id);
        assert_eq!(row[4], "UNPROVEN", "{id}");
        assert!(row[5].contains("B2"), "{id} does not name B2");
    }
    assert_eq!(get("L06b")[4], "UNPROVEN");
    assert!(get("L06b")[5].contains("#882"));
    for id in ["S01", "S02"] {
        assert_eq!(get(id)[4], "UNPROVEN", "{id}");
    }
    assert!(
        all.iter().skip(1).all(|row| row[4] != "FAIL"),
        "a row says FAIL"
    );
}

#[test]
fn the_supported_versions_table_names_the_pins_the_hashes_and_the_gaps_866() {
    let text = fs::read_to_string(docs().join("supported.md")).expect("supported.md is missing");
    let wf = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../busfactory-rigyard-wf/patch");
    for patch in ["wave-factory-admit.patch", "wave-factory-queue-feed.patch"] {
        let sha = install::sha256_file(&wf.join(patch)).unwrap();
        assert!(
            text.contains(&sha),
            "{patch} ({sha}) is not in supported.md"
        );
    }
    assert!(text.contains(install::PIN));
    for needle in [
        "| Wave Factory",
        "| Rigyard",
        "| Kernel",
        "| systemd",
        "| cgroup",
        "| Toolchain",
        "## Gaps",
        "## Not claimed",
    ] {
        assert!(text.contains(needle), "supported.md lacks {needle:?}");
    }
    let gaps = text.lines().filter(|l| l.starts_with("- G")).count();
    assert!(gaps >= 8, "only {gaps} named gaps");
}
