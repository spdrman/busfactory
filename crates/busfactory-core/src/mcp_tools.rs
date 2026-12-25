use globset::Glob;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToolId {
    WorkflowList,
    WorkflowGet,
    WorkflowExplain,
    WorkflowValidate,
    WorkflowDryRun,
    AgentList,
    WorkflowPlan,
    AgentShow,
    AgentWhere,
    DriverStats,
    SkillList,
    SkillShow,
    AccountList,
    SavedSessionList,
    SavedSessionShow,
    HandoffList,
    HandoffShow,
    LedgerShow,
    MemoryRecall,
    RunsList,
    RunsInspect,
    ConfigPath,
    ConfigShow,
    ConfigValidate,
    SchedulePrint,
    Doctor,
    Version,
    CapabilityList,
    CapabilityAllow,
    CapabilityDeny,
    WorkflowCreate,
    WorkflowUpdate,
    WorkflowRun,
    AgentRun,
    ShiftStatus,
    RunCancel,
    WorkflowResume,
    SessionList,
    SessionStatus,
    SessionSend,
    SessionCommand,
    SessionCancel,
    SessionTranscript,
    SessionPermission,
    BusfactoryAttach,
    NextStop,
    StopResult,
    StopAck,
    StopToolCall,
    AttachedWorkflowRun,
    AttachedWorkflowStatus,
    AttachedWorkflowCancel,
    AttachedWorkflowResume,
    SessionPresent,
    WorkflowShowInSession,
    DepotSubmit,
    DepotStatus,
    DepotList,
    DepotWait,
    DepotLogs,
    DepotWorkers,
    DepotQueue,
    DepotCacheList,
    DepotArtifacts,
    DepotFetchArtifact,
    DepotCancel,
    DepotRetry,
    DepotProbeHosts,
    DepotSetupPlan,
    DepotSetupApply,
    DepotSetupVerify,
    WorkflowPack,
    WorkflowInstall,
    WorkflowDiff,
    WorkflowManifest,
    WorkflowExport,
    AgentNew,
    AgentImport,
    ConfigInit,
    ProjectInit,
    HandoffCreate,
    LedgerNew,
    LogbookUpdate,
    MemoryAdd,
    MemoryIndex,
    SkillImport,
    SessionPrune,
    ExtensionsTest,
    ToolAdd,
    ToolList,
    ToolRemove,
    ExtensionSearch,
    ExtensionInstall,
    ExtensionVerify,
    ExtensionUpdate,
    ExtensionRemove,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Needs {
    Always,
    Changeable,
    Cap(&'static str),
    Session(&'static str),
    Depot,
    DepotCap(&'static str),
    Hosts,
    HostsCap(&'static str),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Confirmation {
    None,
    Retype,
    RetypeEveryTime,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cost {
    None,
    Capped,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LoopGuard {
    None,
    Guarded,
}

#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub id: ToolId,
    pub name: &'static str,
    pub needs: Needs,
    pub confirmation: Confirmation,
    pub session_gate: bool,
    pub cost: Cost,
    pub loop_guard: LoopGuard,
}

const fn row(id: ToolId, name: &'static str, needs: Needs) -> Row {
    Row {
        id,
        name,
        needs,
        confirmation: Confirmation::None,
        session_gate: false,
        cost: Cost::None,
        loop_guard: LoopGuard::None,
    }
}

pub static TABLE: [Row; 96] = [
    row(ToolId::WorkflowList, "route_list", Needs::Always),
    row(ToolId::WorkflowGet, "route_get", Needs::Always),
    row(ToolId::WorkflowExplain, "route_explain", Needs::Always),
    row(ToolId::WorkflowValidate, "route_validate", Needs::Always),
    row(ToolId::WorkflowDryRun, "route_dry_run", Needs::Always),
    row(ToolId::AgentList, "driver_list", Needs::Always),
    row(ToolId::WorkflowPlan, "route_plan", Needs::Always),
    row(ToolId::AgentShow, "agent_show", Needs::Always),
    row(ToolId::AgentWhere, "agent_where", Needs::Always),
    row(ToolId::DriverStats, "driver_stats", Needs::Always),
    row(ToolId::SkillList, "skill_list", Needs::Always),
    row(ToolId::SkillShow, "skill_show", Needs::Always),
    row(ToolId::AccountList, "account_list", Needs::Always),
    row(
        ToolId::SavedSessionList,
        "saved_session_list",
        Needs::Always,
    ),
    row(
        ToolId::SavedSessionShow,
        "saved_session_show",
        Needs::Always,
    ),
    row(ToolId::HandoffList, "handoff_list", Needs::Always),
    row(ToolId::HandoffShow, "handoff_show", Needs::Always),
    row(ToolId::LedgerShow, "ledger_show", Needs::Always),
    row(ToolId::MemoryRecall, "memory_recall", Needs::Always),
    row(ToolId::RunsList, "runs_list", Needs::Always),
    row(ToolId::RunsInspect, "runs_inspect", Needs::Always),
    row(ToolId::ConfigPath, "config_path", Needs::Always),
    row(ToolId::ConfigShow, "config_show", Needs::Always),
    row(ToolId::ConfigValidate, "config_validate", Needs::Always),
    row(ToolId::SchedulePrint, "schedule_print", Needs::Always),
    row(ToolId::Doctor, "doctor", Needs::Always),
    row(ToolId::Version, "version", Needs::Always),
    row(ToolId::CapabilityList, "capability_list", Needs::Always),
    row(
        ToolId::CapabilityAllow,
        "capability_allow",
        Needs::Changeable,
    ),
    row(ToolId::CapabilityDeny, "capability_deny", Needs::Changeable),
    Row {
        confirmation: Confirmation::RetypeEveryTime,
        ..row(ToolId::WorkflowCreate, "route_create", Needs::Cap("write"))
    },
    Row {
        confirmation: Confirmation::RetypeEveryTime,
        ..row(ToolId::WorkflowUpdate, "route_update", Needs::Cap("write"))
    },
    Row {
        confirmation: Confirmation::Retype,
        cost: Cost::Capped,
        loop_guard: LoopGuard::Guarded,
        ..row(ToolId::WorkflowRun, "route_run", Needs::Cap("run"))
    },
    Row {
        confirmation: Confirmation::Retype,
        cost: Cost::Capped,
        loop_guard: LoopGuard::Guarded,
        ..row(ToolId::AgentRun, "driver_run", Needs::Cap("run"))
    },
    row(ToolId::ShiftStatus, "shift_status", Needs::Cap("run")),
    row(ToolId::RunCancel, "execution_cancel", Needs::Cap("run")),
    Row {
        confirmation: Confirmation::Retype,
        cost: Cost::Capped,
        loop_guard: LoopGuard::Guarded,
        ..row(ToolId::WorkflowResume, "journey_resume", Needs::Cap("run"))
    },
    row(
        ToolId::SessionList,
        "session_list",
        Needs::Session("session-list"),
    ),
    row(
        ToolId::SessionStatus,
        "session_status",
        Needs::Session("session-status"),
    ),
    Row {
        confirmation: Confirmation::Retype,
        session_gate: true,
        loop_guard: LoopGuard::Guarded,
        ..row(
            ToolId::SessionSend,
            "session_send",
            Needs::Session("session-send"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        session_gate: true,
        loop_guard: LoopGuard::Guarded,
        ..row(
            ToolId::SessionCommand,
            "session_command",
            Needs::Session("session-command"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        session_gate: true,
        ..row(
            ToolId::SessionCancel,
            "session_cancel",
            Needs::Session("session-cancel"),
        )
    },
    row(
        ToolId::SessionTranscript,
        "session_transcript",
        Needs::Session("session-transcript"),
    ),
    Row {
        confirmation: Confirmation::Retype,
        session_gate: true,
        ..row(
            ToolId::SessionPermission,
            "session_permission",
            Needs::Session("permission"),
        )
    },
    row(
        ToolId::BusfactoryAttach,
        "busfactory_attach",
        Needs::Session("attach"),
    ),
    Row {
        loop_guard: LoopGuard::Guarded,
        ..row(ToolId::NextStop, "next_stop", Needs::Session("attach"))
    },
    row(ToolId::StopResult, "stop_result", Needs::Session("attach")),
    row(ToolId::StopAck, "stop_ack", Needs::Session("attach")),
    row(
        ToolId::StopToolCall,
        "stop_tool_call",
        Needs::Session("attach"),
    ),
    Row {
        confirmation: Confirmation::Retype,
        loop_guard: LoopGuard::Guarded,
        ..row(
            ToolId::AttachedWorkflowRun,
            "attached_route_run",
            Needs::Session("attach-run"),
        )
    },
    row(
        ToolId::AttachedWorkflowStatus,
        "attached_journey_status",
        Needs::Session("attach-run"),
    ),
    Row {
        confirmation: Confirmation::Retype,
        session_gate: true,
        ..row(
            ToolId::AttachedWorkflowCancel,
            "attached_journey_cancel",
            Needs::Session("attach-run"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        session_gate: true,
        loop_guard: LoopGuard::Guarded,
        ..row(
            ToolId::AttachedWorkflowResume,
            "attached_journey_resume",
            Needs::Session("attach-run"),
        )
    },
    row(
        ToolId::SessionPresent,
        "session_present",
        Needs::Session("present"),
    ),
    row(
        ToolId::WorkflowShowInSession,
        "route_show_in_session",
        Needs::Session("present"),
    ),
    row(ToolId::DepotSubmit, "depot_submit", Needs::Depot),
    row(ToolId::DepotStatus, "depot_status", Needs::Depot),
    row(ToolId::DepotList, "depot_passengers", Needs::Depot),
    row(ToolId::DepotWait, "depot_wait", Needs::Depot),
    row(ToolId::DepotLogs, "depot_logs", Needs::Depot),
    row(ToolId::DepotWorkers, "depot_buses", Needs::Depot),
    row(ToolId::DepotQueue, "depot_queue", Needs::Depot),
    row(ToolId::DepotCacheList, "depot_cache_list", Needs::Depot),
    row(ToolId::DepotArtifacts, "depot_parcels", Needs::Depot),
    row(
        ToolId::DepotFetchArtifact,
        "depot_fetch_parcel",
        Needs::Depot,
    ),
    row(
        ToolId::DepotCancel,
        "depot_cancel",
        Needs::DepotCap("depot-control"),
    ),
    row(
        ToolId::DepotRetry,
        "depot_retry",
        Needs::DepotCap("depot-control"),
    ),
    row(ToolId::DepotProbeHosts, "depot_probe_hosts", Needs::Hosts),
    row(
        ToolId::DepotSetupPlan,
        "depot_setup_plan",
        Needs::HostsCap("depot-setup"),
    ),
    row(
        ToolId::DepotSetupApply,
        "depot_setup_apply",
        Needs::HostsCap("depot-setup"),
    ),
    row(
        ToolId::DepotSetupVerify,
        "depot_setup_verify",
        Needs::HostsCap("depot-setup"),
    ),
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::WorkflowPack,
            "workflow_pack",
            Needs::Cap("route-pack"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::WorkflowInstall,
            "workflow_install",
            Needs::Cap("route-install"),
        )
    },
    row(
        ToolId::WorkflowDiff,
        "workflow_diff",
        Needs::Cap("route-diff"),
    ),
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::WorkflowManifest,
            "workflow_manifest",
            Needs::Cap("route-manifest"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::WorkflowExport,
            "workflow_export",
            Needs::Cap("route-export"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(ToolId::AgentNew, "agent_new", Needs::Cap("driver-new"))
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::AgentImport,
            "driver_import",
            Needs::Cap("driver-import"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(ToolId::ConfigInit, "config_init", Needs::Cap("config-init"))
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::ProjectInit,
            "project_init",
            Needs::Cap("project-init"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::HandoffCreate,
            "handoff_create",
            Needs::Cap("transfer-create"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(ToolId::LedgerNew, "ledger_new", Needs::Cap("logbook-new"))
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::LogbookUpdate,
            "logbook_update",
            Needs::Cap("logbook-update"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(ToolId::MemoryAdd, "memory_add", Needs::Cap("memory-add"))
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::MemoryIndex,
            "memory_index",
            Needs::Cap("memory-index"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::SkillImport,
            "skill_import",
            Needs::Cap("skill-import"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::SessionPrune,
            "session_prune",
            Needs::Cap("session-prune"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::ExtensionsTest,
            "extensions_test",
            Needs::Cap("extensions-test"),
        )
    },
    row(ToolId::ToolAdd, "tool_add", Needs::Cap("tools")),
    row(ToolId::ToolList, "tool_list", Needs::Cap("tools")),
    row(ToolId::ToolRemove, "tool_remove", Needs::Cap("tools")),
    row(
        ToolId::ExtensionSearch,
        "extension_search",
        Needs::Cap("tools"),
    ),
    row(
        ToolId::ExtensionInstall,
        "extension_install",
        Needs::Cap("tools"),
    ),
    row(
        ToolId::ExtensionVerify,
        "extension_verify",
        Needs::Cap("tools"),
    ),
    row(
        ToolId::ExtensionUpdate,
        "extension_update",
        Needs::Cap("tools"),
    ),
    row(
        ToolId::ExtensionRemove,
        "extension_remove",
        Needs::Cap("tools"),
    ),
];

pub fn by_name(name: &str) -> Option<&'static Row> {
    TABLE.iter().find(|r| r.name == name)
}

pub fn of(id: ToolId) -> &'static Row {
    &TABLE[id as usize]
}

pub fn provides(pattern: &str) -> bool {
    if !pattern.contains(['*', '?', '[', '{']) {
        return by_name(pattern).is_some();
    }
    Glob::new(pattern).is_ok_and(|g| {
        let matcher = g.compile_matcher();
        TABLE.iter().any(|r| matcher.is_match(r.name))
    })
}

impl Needs {
    pub fn listed(
        self,
        on: impl Fn(&str) -> bool,
        session: bool,
        depot: bool,
        hosts: bool,
        changeable: bool,
    ) -> bool {
        match self {
            Needs::Always => true,
            Needs::Changeable => changeable,
            Needs::Cap(cap) => on(cap),
            Needs::Session(cap) => session && on(cap),
            Needs::Depot => depot,
            Needs::DepotCap(cap) => depot && on(cap),
            Needs::Hosts => depot && hosts,
            Needs::HostsCap(cap) => depot && hosts && on(cap),
        }
    }
}
