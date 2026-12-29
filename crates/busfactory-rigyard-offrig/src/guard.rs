use uuid::Uuid;

pub const MARKER_ENV: &str = "RIGYARD_ATTEMPT_ID";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    BareOrShimForm,
    Loopback,
    ShellOrMcp,
    DetachOrReattach,
    RigMissing,
    RigLocal,
    Tty,
    PortForward,
    IsolatedOrRecreate,
    SecretOrInheritedEnv,
    JsonNotStream,
    ReportFileMissing,
    ConflictNotFail,
    DaemonMode,
    MarkerMissing,
    MarkerMismatch,
    UnknownFlag,
    CommandMissing,
}

impl Rejection {
    pub const ALL: [Self; 18] = [
        Self::BareOrShimForm,
        Self::Loopback,
        Self::ShellOrMcp,
        Self::DetachOrReattach,
        Self::RigMissing,
        Self::RigLocal,
        Self::Tty,
        Self::PortForward,
        Self::IsolatedOrRecreate,
        Self::SecretOrInheritedEnv,
        Self::JsonNotStream,
        Self::ReportFileMissing,
        Self::ConflictNotFail,
        Self::DaemonMode,
        Self::MarkerMissing,
        Self::MarkerMismatch,
        Self::UnknownFlag,
        Self::CommandMissing,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::BareOrShimForm => "bare_or_shim_form",
            Self::Loopback => "loopback",
            Self::ShellOrMcp => "shell_or_mcp",
            Self::DetachOrReattach => "detach_or_reattach",
            Self::RigMissing => "rig_missing",
            Self::RigLocal => "rig_local",
            Self::Tty => "tty",
            Self::PortForward => "port_forward",
            Self::IsolatedOrRecreate => "isolated_or_recreate",
            Self::SecretOrInheritedEnv => "secret_or_inherited_env",
            Self::JsonNotStream => "json_not_stream",
            Self::ReportFileMissing => "report_file_missing",
            Self::ConflictNotFail => "conflict_not_fail",
            Self::DaemonMode => "daemon_mode",
            Self::MarkerMissing => "marker_missing",
            Self::MarkerMismatch => "marker_mismatch",
            Self::UnknownFlag => "unknown_flag",
            Self::CommandMissing => "command_missing",
        }
    }

    pub fn reason(self) -> &'static str {
        match self {
            Self::BareOrShimForm => "only offrig run is a dispatch; the shim and the bare form can fall back to the host",
            Self::Loopback => "_loopback runs the command on the client through a local worker",
            Self::ShellOrMcp => "interactive and agent surfaces have no run to track",
            Self::DetachOrReattach => "Offrig has no run id, so a run cannot be looked up, killed or reattached by id",
            Self::RigMissing => "a rig name must always be explicit",
            Self::RigLocal => "the local rig is the implicit container rig, not a selected target",
            Self::Tty => "a pty merges stdout and stderr, so the stream and the exit evidence are lost",
            Self::PortForward => "forwards keep a listener on the client after the run",
            Self::IsolatedOrRecreate => "sandbox deletion and reset semantics are not proven",
            Self::SecretOrInheritedEnv => "inherited or secret values bypass the transfer rules",
            Self::JsonNotStream => "without the event stream there is no run start and no terminal event to classify",
            Self::ReportFileMissing => "the report file is the second witness of the terminal event",
            Self::ConflictNotFail => "only the fail policy keeps exit 124 distinguishable",
            Self::DaemonMode => "what a daemon does to a run when the client dies is not proven",
            Self::MarkerMissing => "without the attempt marker a probe cannot find the run on the rig",
            Self::MarkerMismatch => "the marker must be this attempt's id, or a probe finds the wrong run",
            Self::UnknownFlag => "the allow list is closed",
            Self::CommandMissing => "a run needs a command after the separator",
        }
    }
}

pub fn vet(_args: &[String], _attempt_id: Uuid) -> Result<(), Rejection> {
    Ok(())
}
