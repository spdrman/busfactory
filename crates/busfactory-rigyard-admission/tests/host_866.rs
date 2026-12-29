use std::path::PathBuf;

use busfactory_rigyard_admission::host;

#[test]
fn the_state_home_is_one_folder_for_every_rigyard_program_866() {
    let home = std::env::var_os("HOME");
    let xdg = std::env::var_os("XDG_STATE_HOME");

    std::env::set_var("XDG_STATE_HOME", "/srv/state");
    assert_eq!(host::state_home(), PathBuf::from("/srv/state/rigyard"));

    std::env::set_var("XDG_STATE_HOME", "");
    std::env::set_var("HOME", "/home/dev");
    assert_eq!(
        host::state_home(),
        PathBuf::from("/home/dev/.local/state/rigyard")
    );

    std::env::remove_var("XDG_STATE_HOME");
    assert_eq!(
        host::state_home(),
        PathBuf::from("/home/dev/.local/state/rigyard")
    );

    match xdg {
        Some(value) => std::env::set_var("XDG_STATE_HOME", value),
        None => std::env::remove_var("XDG_STATE_HOME"),
    }
    match home {
        Some(value) => std::env::set_var("HOME", value),
        None => std::env::remove_var("HOME"),
    }
}

#[test]
fn the_machine_id_is_the_first_file_with_text_in_it_866() {
    let expected = [
        "/etc/machine-id",
        "/var/lib/dbus/machine-id",
        "/proc/sys/kernel/hostname",
    ]
    .iter()
    .filter_map(|file| std::fs::read_to_string(file).ok())
    .map(|text| text.trim().to_string())
    .find(|text| !text.is_empty())
    .unwrap_or_else(|| "local".to_string());
    assert_eq!(host::machine_id(), expected);
    assert!(!host::machine_id().is_empty());
}
