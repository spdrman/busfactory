mod common;

use std::fs;

use busfactory_testkit::xdg_temp;
use common::{busfactory, command, stderr};

const SECRET: &str = "sk-live-4f9a1c77";

#[test]
fn a_start_with_unknown_keys_is_refused_and_lists_all_of_them_with_no_value_790() {
    let home = xdg_temp();
    let cfg = home.path().join("c.toml");
    fs::write(
        &cfg,
        format!(
            "[tools]\nbash_timeout_sec = \"{SECRET}\"\nread_max_line = 9\n\n[control]\npresnt = true\n"
        ),
    )
    .unwrap();
    let out = command(home.path())
        .env("BUSFACTORY_CONFIG", &cfg)
        .args(["run", "--json", "--driver", "explore", "hi"])
        .output()
        .unwrap();
    let said = stderr(&out);
    assert_eq!(out.status.code(), Some(3), "{said}");
    assert!(out.stdout.is_empty());
    assert!(
        said.contains("c.toml:2: unknown key tools.bash_timeout_sec"),
        "{said}"
    );
    assert!(
        said.contains("did you mean tools.bash_timeout_secs?"),
        "{said}"
    );
    assert!(
        said.contains("c.toml:3: unknown key tools.read_max_line"),
        "{said}"
    );
    assert!(
        said.contains("did you mean tools.read_max_lines?"),
        "{said}"
    );
    assert!(
        said.contains("c.toml:6: unknown key control.presnt"),
        "{said}"
    );
    assert!(said.contains("did you mean control.present?"), "{said}");
    assert!(said.contains("docs/MIGRATION.md"), "{said}");
    assert!(!said.contains(SECRET), "{said}");
}

#[test]
fn doctor_names_the_folders_of_the_config_directory_that_are_not_read_790() {
    let home = xdg_temp();
    let dir = home.path().join(".config/busfactory");
    for read in ["drivers", "skills", "routes", "providers"] {
        fs::create_dir_all(dir.join(read)).unwrap();
    }
    for ignored in ["stale-folder", "old-notes"] {
        fs::create_dir_all(dir.join(ignored)).unwrap();
    }
    fs::write(dir.join("config.toml"), "").unwrap();
    fs::write(dir.join("a-plain-file.txt"), "").unwrap();
    let out = busfactory(home.path(), &["doctor"]);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let row = text
        .lines()
        .find(|l| l.contains("config folders"))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(
        row.contains("stale-folder") && row.contains("old-notes"),
        "{row}"
    );
    for read in ["drivers", "skills", "routes", "providers", "a-plain-file"] {
        assert!(!row.contains(read), "{row}");
    }
}

#[test]
fn doctor_says_nothing_about_folders_when_every_folder_is_read_790() {
    let home = xdg_temp();
    let dir = home.path().join(".config/busfactory");
    fs::create_dir_all(dir.join("drivers")).unwrap();
    let out = busfactory(home.path(), &["doctor"]);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(!text.contains("not read"), "{text}");
}
