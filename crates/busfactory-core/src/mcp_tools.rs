use globset::Glob;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToolId {
    RouteList,
    RouteGet,
    RouteExplain,
    RouteValidate,
    RouteDryRun,
    DriverList,
    RoutePlan,
    DriverShow,
    DriverWhere,
    DriverStats,
    SkillList,
    SkillShow,
    AccountList,
    SavedSessionList,
    SavedSessionShow,
    TransferList,
    TransferShow,
    LogbookShow,
    MemoryRecall,
    RecordedRunsList,
    RecordedRunsInspect,
    RecordedRunsReplay,
    RecordedRunsCompare,
    RecordedRunsRepro,
    RecordedRunsRerun,
    SavedSessionLog,
    SavedSessionReplay,
    SavedSessionResume,
    SavedSessionExport,
    DriverValidate,
    SkillValidate,
    ConfigPath,
    ConfigShow,
    ConfigValidate,
    TimetablePrint,
    Doctor,
    Version,
    CapabilityList,
    CapabilityAllow,
    CapabilityDeny,
    RouteCreate,
    RouteUpdate,
    RouteRun,
    DriverRun,
    ExecutionStatus,
    ExecutionCancel,
    JourneyResume,
    DriverEval,
    ConfigEdit,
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
    AttachedRouteRun,
    AttachedJourneyStatus,
    AttachedJourneyCancel,
    AttachedJourneyResume,
    SessionPresent,
    RouteShowInSession,
    DepotSubmit,
    DepotStatus,
    DepotList,
    DepotWait,
    DepotLogs,
    DepotBuses,
    DepotQueue,
    DepotCacheList,
    DepotParcels,
    DepotFetchParcel,
    DepotCancel,
    DepotRetry,
    DepotProbeHosts,
    DepotSetupPlan,
    DepotSetupApply,
    DepotSetupVerify,
    DepotYardMaintain,
    DepotBusCheckIn,
    DepotBusCheckOut,
    DepotBusRole,
    DepotGuardUpdate,
    DepotCacheStatus,
    DepotCacheDrop,
    RoutePack,
    RouteInstall,
    RouteDiff,
    RouteManifest,
    RouteExport,
    DriverNew,
    DriverImport,
    ConfigInit,
    ProjectInit,
    TransferCreate,
    LogbookNew,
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
    ExtensionList,
    ExtensionEnable,
    ExtensionDisable,
    ExtensionPin,
    ExtensionUnpin,
    ExtensionRollback,
    ExtensionPublish,
    DepotReload,
    DepotRestart,
    DepotAudit,
    DepotReport,
    DepotTune,
    DepotStateMove,
    DepotConfigSet,
    DepotBackupStatus,
    DepotBackupDrill,
    DepotBackupRestore,
    DepotFailover,
    DepotLabHost,
    DepotDiskProbe,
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
    pub person: bool,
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
        person: false,
        cost: Cost::None,
        loop_guard: LoopGuard::None,
    }
}

pub static TABLE: [Row; 135] = [
    row(ToolId::RouteList, "route_list", Needs::Always),
    row(ToolId::RouteGet, "route_get", Needs::Always),
    row(ToolId::RouteExplain, "route_explain", Needs::Always),
    row(ToolId::RouteValidate, "route_validate", Needs::Always),
    row(ToolId::RouteDryRun, "route_dry_run", Needs::Always),
    row(ToolId::DriverList, "driver_list", Needs::Always),
    row(ToolId::RoutePlan, "route_plan", Needs::Always),
    row(ToolId::DriverShow, "driver_show", Needs::Always),
    row(ToolId::DriverWhere, "driver_where", Needs::Always),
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
    row(ToolId::TransferList, "transfer_list", Needs::Always),
    row(ToolId::TransferShow, "transfer_show", Needs::Always),
    row(ToolId::LogbookShow, "logbook_show", Needs::Always),
    row(ToolId::MemoryRecall, "memory_recall", Needs::Always),
    row(
        ToolId::RecordedRunsList,
        "recorded_runs_list",
        Needs::Always,
    ),
    row(
        ToolId::RecordedRunsInspect,
        "recorded_runs_inspect",
        Needs::Always,
    ),
    row(
        ToolId::RecordedRunsReplay,
        "recorded_runs_replay",
        Needs::Always,
    ),
    row(
        ToolId::RecordedRunsCompare,
        "recorded_runs_compare",
        Needs::Always,
    ),
    row(
        ToolId::RecordedRunsRepro,
        "recorded_runs_repro",
        Needs::Always,
    ),
    row(
        ToolId::RecordedRunsRerun,
        "recorded_runs_rerun",
        Needs::Always,
    ),
    row(ToolId::SavedSessionLog, "saved_session_log", Needs::Always),
    row(
        ToolId::SavedSessionReplay,
        "saved_session_replay",
        Needs::Always,
    ),
    row(
        ToolId::SavedSessionResume,
        "saved_session_resume",
        Needs::Always,
    ),
    row(
        ToolId::SavedSessionExport,
        "saved_session_export",
        Needs::Cap("session-transcript"),
    ),
    row(ToolId::DriverValidate, "driver_validate", Needs::Always),
    row(ToolId::SkillValidate, "skill_validate", Needs::Always),
    row(ToolId::ConfigPath, "config_path", Needs::Always),
    row(ToolId::ConfigShow, "config_show", Needs::Always),
    row(ToolId::ConfigValidate, "config_validate", Needs::Always),
    row(ToolId::TimetablePrint, "timetable_print", Needs::Always),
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
        ..row(ToolId::RouteCreate, "route_create", Needs::Cap("write"))
    },
    Row {
        confirmation: Confirmation::RetypeEveryTime,
        ..row(ToolId::RouteUpdate, "route_update", Needs::Cap("write"))
    },
    Row {
        confirmation: Confirmation::Retype,
        cost: Cost::Capped,
        loop_guard: LoopGuard::Guarded,
        ..row(ToolId::RouteRun, "route_run", Needs::Cap("run"))
    },
    Row {
        confirmation: Confirmation::Retype,
        cost: Cost::Capped,
        loop_guard: LoopGuard::Guarded,
        ..row(ToolId::DriverRun, "driver_run", Needs::Cap("run"))
    },
    row(
        ToolId::ExecutionStatus,
        "execution_status",
        Needs::Cap("run"),
    ),
    row(
        ToolId::ExecutionCancel,
        "execution_cancel",
        Needs::Cap("run"),
    ),
    Row {
        confirmation: Confirmation::Retype,
        cost: Cost::Capped,
        loop_guard: LoopGuard::Guarded,
        ..row(ToolId::JourneyResume, "journey_resume", Needs::Cap("run"))
    },
    Row {
        confirmation: Confirmation::Retype,
        loop_guard: LoopGuard::Guarded,
        ..row(ToolId::DriverEval, "driver_eval", Needs::Cap("driver-eval"))
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(ToolId::ConfigEdit, "config_edit", Needs::Cap("config-edit"))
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
            ToolId::AttachedRouteRun,
            "attached_route_run",
            Needs::Session("attach-run"),
        )
    },
    row(
        ToolId::AttachedJourneyStatus,
        "attached_journey_status",
        Needs::Session("attach-run"),
    ),
    Row {
        confirmation: Confirmation::Retype,
        session_gate: true,
        ..row(
            ToolId::AttachedJourneyCancel,
            "attached_journey_cancel",
            Needs::Session("attach-run"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        session_gate: true,
        loop_guard: LoopGuard::Guarded,
        ..row(
            ToolId::AttachedJourneyResume,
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
        ToolId::RouteShowInSession,
        "route_show_in_session",
        Needs::Session("present"),
    ),
    row(ToolId::DepotSubmit, "depot_submit", Needs::Depot),
    row(ToolId::DepotStatus, "depot_status", Needs::Depot),
    row(ToolId::DepotList, "depot_passengers", Needs::Depot),
    row(ToolId::DepotWait, "depot_wait", Needs::Depot),
    row(ToolId::DepotLogs, "depot_logs", Needs::Depot),
    row(ToolId::DepotBuses, "depot_buses", Needs::Depot),
    row(ToolId::DepotQueue, "depot_queue", Needs::Depot),
    row(ToolId::DepotCacheList, "depot_cache_list", Needs::Depot),
    row(ToolId::DepotParcels, "depot_parcels", Needs::Depot),
    row(ToolId::DepotFetchParcel, "depot_fetch_parcel", Needs::Depot),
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
    Row {
        confirmation: Confirmation::Retype,
        person: true,
        ..row(
            ToolId::DepotSetupApply,
            "depot_setup_apply",
            Needs::HostsCap("depot-setup"),
        )
    },
    row(
        ToolId::DepotSetupVerify,
        "depot_setup_verify",
        Needs::HostsCap("depot-setup"),
    ),
    Row {
        confirmation: Confirmation::Retype,
        person: true,
        ..row(
            ToolId::DepotYardMaintain,
            "depot_yard_maintain",
            Needs::DepotCap("depot-control"),
        )
    },
    row(
        ToolId::DepotBusCheckIn,
        "depot_bus_check_in",
        Needs::DepotCap("depot-control"),
    ),
    Row {
        confirmation: Confirmation::Retype,
        person: true,
        ..row(
            ToolId::DepotBusCheckOut,
            "depot_bus_check_out",
            Needs::DepotCap("depot-control"),
        )
    },
    row(
        ToolId::DepotBusRole,
        "depot_bus_role",
        Needs::DepotCap("depot-control"),
    ),
    Row {
        confirmation: Confirmation::Retype,
        person: true,
        ..row(
            ToolId::DepotGuardUpdate,
            "depot_guard_update",
            Needs::DepotCap("depot-control"),
        )
    },
    row(ToolId::DepotCacheStatus, "depot_cache_status", Needs::Depot),
    Row {
        confirmation: Confirmation::Retype,
        person: true,
        ..row(
            ToolId::DepotCacheDrop,
            "depot_cache_drop",
            Needs::DepotCap("depot-control"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(ToolId::RoutePack, "route_pack", Needs::Cap("route-pack"))
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::RouteInstall,
            "route_install",
            Needs::Cap("route-install"),
        )
    },
    row(ToolId::RouteDiff, "route_diff", Needs::Cap("route-diff")),
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::RouteManifest,
            "route_manifest",
            Needs::Cap("route-manifest"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::RouteExport,
            "route_export",
            Needs::Cap("route-export"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(ToolId::DriverNew, "driver_new", Needs::Cap("driver-new"))
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::DriverImport,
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
            ToolId::TransferCreate,
            "transfer_create",
            Needs::Cap("transfer-create"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(ToolId::LogbookNew, "logbook_new", Needs::Cap("logbook-new"))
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
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::ExtensionInstall,
            "extension_install",
            Needs::Cap("tools"),
        )
    },
    row(
        ToolId::ExtensionVerify,
        "extension_verify",
        Needs::Cap("tools"),
    ),
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::ExtensionUpdate,
            "extension_update",
            Needs::Cap("tools"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::ExtensionRemove,
            "extension_remove",
            Needs::Cap("tools"),
        )
    },
    row(ToolId::ExtensionList, "extension_list", Needs::Cap("tools")),
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::ExtensionEnable,
            "extension_enable",
            Needs::Cap("tools"),
        )
    },
    row(
        ToolId::ExtensionDisable,
        "extension_disable",
        Needs::Cap("tools"),
    ),
    row(ToolId::ExtensionPin, "extension_pin", Needs::Cap("tools")),
    row(
        ToolId::ExtensionUnpin,
        "extension_unpin",
        Needs::Cap("tools"),
    ),
    Row {
        confirmation: Confirmation::Retype,
        ..row(
            ToolId::ExtensionRollback,
            "extension_rollback",
            Needs::Cap("tools"),
        )
    },
    row(
        ToolId::ExtensionPublish,
        "extension_publish",
        Needs::Cap("tools"),
    ),
    row(
        ToolId::DepotReload,
        "depot_reload",
        Needs::HostsCap("depot-control"),
    ),
    Row {
        confirmation: Confirmation::Retype,
        person: true,
        ..row(
            ToolId::DepotRestart,
            "depot_restart",
            Needs::HostsCap("depot-control"),
        )
    },
    row(
        ToolId::DepotAudit,
        "depot_audit",
        Needs::HostsCap("depot-control"),
    ),
    row(ToolId::DepotReport, "depot_report", Needs::Hosts),
    row(
        ToolId::DepotTune,
        "depot_tune",
        Needs::HostsCap("depot-control"),
    ),
    Row {
        confirmation: Confirmation::Retype,
        person: true,
        ..row(
            ToolId::DepotStateMove,
            "depot_state_move",
            Needs::HostsCap("depot-control"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        person: true,
        ..row(
            ToolId::DepotConfigSet,
            "depot_config_set",
            Needs::HostsCap("depot-control"),
        )
    },
    row(
        ToolId::DepotBackupStatus,
        "depot_backup_status",
        Needs::HostsCap("depot-control"),
    ),
    row(
        ToolId::DepotBackupDrill,
        "depot_backup_drill",
        Needs::HostsCap("depot-control"),
    ),
    Row {
        confirmation: Confirmation::Retype,
        person: true,
        ..row(
            ToolId::DepotBackupRestore,
            "depot_backup_restore",
            Needs::HostsCap("depot-control"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        person: true,
        ..row(
            ToolId::DepotFailover,
            "depot_failover",
            Needs::HostsCap("depot-control"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        person: true,
        ..row(
            ToolId::DepotLabHost,
            "depot_lab_host",
            Needs::HostsCap("depot-control"),
        )
    },
    Row {
        confirmation: Confirmation::Retype,
        person: true,
        ..row(
            ToolId::DepotDiskProbe,
            "depot_disk_probe",
            Needs::HostsCap("depot-control"),
        )
    },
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
