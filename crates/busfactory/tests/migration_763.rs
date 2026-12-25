use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn page(name: &str) -> String {
    std::fs::read_to_string(root().join(name)).unwrap()
}

#[test]
fn no_page_promises_that_nothing_was_renamed() {
    for (file, promise) in [
        ("README.md", "Your config loads as it is"),
        ("docs/PROVIDERS.md", "A 0.1.0 config loads unchanged"),
        ("docs/MIGRATION.md", "Every 0.1.0 config loads unchanged"),
        ("docs/MIGRATION.md", "Nothing here has to be done"),
        (
            "docs/MIGRATION.md",
            "I did not remove or rename a config key",
        ),
        ("docs/MIGRATION.md", "that is a bug I want to know about"),
    ] {
        assert!(
            !page(file).contains(promise),
            "{file} still says: {promise}"
        );
    }
    for file in ["README.md", "docs/PROVIDERS.md"] {
        assert!(
            page(file).contains("To 0.4.1"),
            "{file} does not point at the 0.4.1 section"
        );
    }
}

#[test]
fn the_migration_page_walks_through_every_place_a_name_has_to_change() {
    let text = page("docs/MIGRATION.md");
    let at = text
        .find("\n## To 0.4.1\n")
        .expect("a section called To 0.4.1");
    let first_old = text
        .find("\n## From 0.1.0")
        .expect("the older sections follow it");
    assert!(at < first_old, "the 0.4.1 section is not first");
    let section = &text[at..first_old];
    for heading in [
        "### Before anything",
        "### config.toml",
        "### Routes and drivers",
        "### Environment variables",
        "### Folders",
        "### Hooks",
        "### MCP clients",
        "### Scripts",
        "### A depot fleet",
        "### Build caches",
    ] {
        assert!(section.contains(heading), "no heading {heading}");
    }
    for needle in [
        "[drivers]",
        "[instructor]",
        "[navigator]",
        "[[timetable]]",
        "max_concurrent_shifts",
        "BUSFACTORY_MAX_CONCURRENT_SHIFTS",
        "BUSFACTORY_SHIFT_ID",
        "[[stop]]",
        "[[connection]]",
        "route-runs",
        "driver-memory",
        "execution",
        "journey_id",
        "mcp__busfactory__",
        "[fleet]",
        "[buses.",
        "ticket_id",
        "depot-protocol: 3",
        "luggage",
        "parcels",
        "--driver",
        "timetable print",
    ] {
        assert!(section.contains(needle), "the section never says {needle}");
    }
}

#[test]
fn the_migration_page_holds_no_old_name() {
    let text = page("docs/MIGRATION.md").to_lowercase();
    for old in [
        ["age", "nt"],
        ["work", "flow"],
        ["advi", "sor"],
        [" rou", "ter"],
        ["led", "ger"],
        ["de", "vq"],
        ["wor", "ker"],
        ["sched", "ule print"],
        ["poo", "l"],
        ["job", "s"],
    ] {
        let word = old.concat();
        assert!(
            !text.contains(&word),
            "the old name {word} stands in docs/MIGRATION.md"
        );
    }
}

#[test]
fn the_wording_nits_of_the_last_review_stay_fixed() {
    for (file, bad) in [
        ("crates/busfactory-mcp/src/depot.rs", "Luggage a workspace"),
        ("crates/busfactory-mcp/src/depot.rs", "Directory to luggage"),
        (
            "crates/busfactory-mcp/src/depot.rs",
            "A workspace to luggage",
        ),
        ("crates/busfactory-depot/src/cli.rs", "worktree to luggage"),
        (
            "crates/busfactory-mcp/src/confirm.rs",
            "an attached route run",
        ),
        (
            "crates/busfactory-mcp/src/confirm.rs",
            "start a run of the driver",
        ),
        ("crates/busfactory/src/cli.rs", "wait, list, nodes"),
    ] {
        assert!(!page(file).contains(bad), "{file} still says: {bad}");
    }
    assert!(
        page("CHANGELOG.md").contains("crontab"),
        "the changelog is silent about printed timetables"
    );
    let log = page("CHANGELOG.md");
    let section = &log[log.find("## [0.4.1]").unwrap()..log.find("## [0.4.0]").unwrap()];
    assert!(
        section.contains("print them again"),
        "no word that old timetable entries have to be printed again"
    );
}
