use busfactory_rigyard_offrig::guard::{vet, Rejection};
use uuid::Uuid;

fn id() -> Uuid {
    Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0861)
}

fn base() -> Vec<String> {
    let marker = format!("RIGYARD_ATTEMPT_ID={}", id());
    [
        "run",
        "--rig",
        "ry09-rig",
        "--json=stream",
        "--report-file",
        "out/r.json",
        "--no-daemon",
        "--conflict",
        "fail",
        "-e",
        marker.as_str(),
        "--",
        "cargo",
        "test",
    ]
    .map(String::from)
    .to_vec()
}

fn without(args: &[&str]) -> Vec<String> {
    let mut out = base();
    for arg in args {
        let at = out.iter().position(|a| a == arg).unwrap();
        out.remove(at);
    }
    out
}

fn without_marker() -> Vec<String> {
    let mut out = base();
    let at = out.iter().position(|a| a == "-e").unwrap();
    out.drain(at..at + 2);
    out
}

fn with_other_marker() -> Vec<String> {
    let mut out = base();
    let at = out.iter().position(|a| a == "-e").unwrap();
    out[at + 1] = format!("RIGYARD_ATTEMPT_ID={}", Uuid::from_u128(7));
    out
}

fn without_command() -> Vec<String> {
    let mut out = base();
    out.truncate(out.iter().position(|a| a == "--").unwrap() + 1);
    out
}

fn without_stream_flag() -> Vec<String> {
    let mut out = base();
    out.retain(|a| a != "--json=stream");
    out
}

fn with_before_separator(extra: &[&str]) -> Vec<String> {
    let mut out = base();
    let at = out.iter().position(|a| a == "--").unwrap();
    for (offset, arg) in extra.iter().enumerate() {
        out.insert(at + offset, (*arg).to_string());
    }
    out
}

fn argv(text: &str) -> Vec<String> {
    text.split_whitespace().map(String::from).collect()
}

macro_rules! rejects {
    ($name:ident, $expected:expr, $args:expr) => {
        #[test]
        fn $name() {
            let args = $args;
            assert_eq!(vet(&args, id()), Err($expected), "{args:?}");
        }
    };
}

#[test]
fn accepts_the_one_allowed_shape() {
    assert_eq!(vet(&base(), id()), Ok(()));
}

#[test]
fn accepts_plain_environment_before_and_flag_looking_words_after_the_separator() {
    let mut args = with_before_separator(&["-e", "RY03_RUN_ID=abc"]);
    args.extend(["--", "-t"].map(String::from));
    assert_eq!(vet(&args, id()), Ok(()));
}

#[test]
fn the_closed_list_has_unique_snake_case_names_and_a_reason_each() {
    let mut names: Vec<&str> = Rejection::ALL.iter().map(|r| r.name()).collect();
    assert_eq!(names.len(), 18);
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), 18);
    for name in names {
        assert!(
            name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'),
            "{name}"
        );
    }
    for rejection in Rejection::ALL {
        assert!(!rejection.reason().is_empty());
    }
}

rejects!(
    rejects_bare_or_shim_form,
    Rejection::BareOrShimForm,
    argv("shim install")
);
rejects!(
    rejects_a_bare_rig_form,
    Rejection::BareOrShimForm,
    argv("--rig ry09-rig -- cargo test")
);
rejects!(
    rejects_loopback,
    Rejection::Loopback,
    argv("_loopback -- cargo test")
);
rejects!(rejects_shell_or_mcp, Rejection::ShellOrMcp, argv("mcp"));
rejects!(
    rejects_detach_or_reattach,
    Rejection::DetachOrReattach,
    argv("reattach 3")
);
rejects!(
    rejects_detach_flag,
    Rejection::DetachOrReattach,
    with_before_separator(&["--detach"])
);
rejects!(
    rejects_rig_missing,
    Rejection::RigMissing,
    without(&["--rig", "ry09-rig"])
);
rejects!(
    rejects_rig_without_name,
    Rejection::RigMissing,
    argv("run --rig --json=stream -- c")
);
rejects!(
    rejects_rig_local,
    Rejection::RigLocal,
    argv("run --rig local --json=stream --report-file r --no-daemon -- c")
);
rejects!(rejects_tty, Rejection::Tty, with_before_separator(&["-t"]));
rejects!(
    rejects_port_forward,
    Rejection::PortForward,
    with_before_separator(&["--port", "9000"])
);
rejects!(
    rejects_reverse_port_forward,
    Rejection::PortForward,
    with_before_separator(&["-R", "9000"])
);
rejects!(
    rejects_isolated_or_recreate,
    Rejection::IsolatedOrRecreate,
    with_before_separator(&["--recreate"])
);
rejects!(
    rejects_secret_or_inherited_env,
    Rejection::SecretOrInheritedEnv,
    with_before_separator(&["--secret", "TOKEN"])
);
rejects!(
    rejects_env_without_a_value,
    Rejection::SecretOrInheritedEnv,
    with_before_separator(&["-e", "HOME"])
);
rejects!(
    rejects_json_not_stream,
    Rejection::JsonNotStream,
    argv("run --rig x --json --report-file r --no-daemon -- c")
);
rejects!(
    rejects_a_missing_stream_flag,
    Rejection::JsonNotStream,
    without_stream_flag()
);
rejects!(
    rejects_report_file_missing,
    Rejection::ReportFileMissing,
    without(&["--report-file", "out/r.json"])
);
rejects!(
    rejects_conflict_not_fail,
    Rejection::ConflictNotFail,
    with_before_separator(&["--conflict", "keep-local"])
);
rejects!(
    rejects_daemon_mode,
    Rejection::DaemonMode,
    without(&["--no-daemon"])
);
rejects!(
    rejects_marker_missing,
    Rejection::MarkerMissing,
    without_marker()
);
rejects!(
    rejects_marker_mismatch,
    Rejection::MarkerMismatch,
    with_other_marker()
);
rejects!(
    rejects_unknown_flag,
    Rejection::UnknownFlag,
    with_before_separator(&["--cpus", "4"])
);
rejects!(
    rejects_command_missing,
    Rejection::CommandMissing,
    without_command()
);
