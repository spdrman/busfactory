# Depot public item map, reuse adapt or retire

Source: crates busfactory-depot, busfactory-depot-core and busfactory-depot-runner at main a773aaf17ece85e9f49323e526e1b73f50576d1f. 1108 items. The classes are PROPOSED (my reading of the inspected source), the list of items is checked against the source by tools/rigyard/ry-01/check_map.py.

## Counts

| Crate | reuse | adapt | retire | of which flagged RY-17 |
|---|---|---|---|---|
| busfactory-depot | 32 | 263 | 162 | 156 |
| busfactory-depot-core | 110 | 341 | 174 | 139 |
| busfactory-depot-runner | 5 | 12 | 9 | 9 |

| Role | reuse | adapt | retire | of which flagged RY-17 |
|---|---|---|---|---|
| admission | 23 | 79 | 0 | 0 |
| caching-luggage | 0 | 6 | 47 | 47 |
| cli | 0 | 82 | 3 | 3 |
| host-probing | 38 | 61 | 26 | 3 |
| queue-journal | 40 | 165 | 0 | 0 |
| receipts | 29 | 81 | 0 | 0 |
| setup-onboarding | 0 | 99 | 29 | 29 |
| swarm-only | 0 | 1 | 240 | 222 |
| test-support | 17 | 42 | 0 | 0 |

## admission

- **adapt** busfactory-depot coordinator/arch_share.rs: tallies placements per CPU architecture for jobs that accept either; kept for multi-host target selection in RY-11. Items (5): Tally, Tally::note, Tally::preferred, Tally::read, WINDOW_MS
- **adapt** busfactory-depot coordinator/headroom.rs: records the host memory reading used by the headroom rule. Items (1): Coordinator::report_memory_available
- **adapt** busfactory-depot coordinator/seat_reservations.rs: serves the reserved against measured seat report of the fleet. Items (1): Coordinator::seat_reservations
- **adapt** busfactory-depot holdback.rs: records why a host is held back from placement. Items (3): HoldLog, HoldLog::ended, HoldLog::observe
- **adapt** busfactory-depot tuning.rs: CLI side of the duration tuning report. Items (9): OUTAGE_GAP_MS, PROPOSED_START_TIMEOUT_S, knobs, load_outages, load_trips, record_outage_on_start, render, run, warnings
- **adapt** busfactory-depot-core bus.rs: host record with fit and wait reasons; renamed host and trimmed of Swarm labels and engine fields. Items (10): Arch, Arch::as_str, BusInfo, BusInfo::bound, BusInfo::could_fit, BusInfo::could_hold, BusInfo::display_name, BusInfo::missing, DeclaredBus, Platform
- **adapt** busfactory-depot-core config.rs: resource profile and limits that admission still needs, named per project in Rigyard. Items (6): Limits, Limits::floor_bytes, PassengerSpec, Profile, ProfilePlatform, RETRY_BRAKE_REASON
- **adapt** busfactory-depot-core config.rs: turns a client request into an admitted, capped request; the first admission rules Rigyard keeps. Items (7): DepotConfig::admit, DepotConfig::cap, DepotConfig::profile, DepotConfig::profile_shape_warnings, DepotConfig::request, DepotConfig::request_noted, DepotConfig::server_reserve
- **adapt** busfactory-depot-core headroom.rs: memory headroom check and back-off after a memory kill; the overcommit rules carry into shared admission (RY-05). Items (10): BUS_BACKOFF_MS, Backoff, Backoff::apply, Backoff::bus_until, Backoff::class_held, CLASS_BACKOFF_MS, Trip, fits, gap, wait
- **adapt** busfactory-depot-core lib.rs: module headroom follows the class of what it carries (10 items). Items (1): headroom
- **adapt** busfactory-depot-core lib.rs: module seat_reservations follows the class of what it carries (11 items). Items (1): seat_reservations
- **adapt** busfactory-depot-core lib.rs: module seats follows the class of what it carries (7 items). Items (1): seats
- **adapt** busfactory-depot-core lib.rs: module toolchain follows the class of what it carries (2 items). Items (1): toolchain
- **adapt** busfactory-depot-core lib.rs: re-export of bus::Arch follows the class of what it carries (1 items). Items (1): Arch
- **adapt** busfactory-depot-core lib.rs: re-export of bus::BusInfo follows the class of what it carries (1 items). Items (1): BusInfo
- **adapt** busfactory-depot-core lib.rs: re-export of bus::Platform follows the class of what it carries (1 items). Items (1): Platform
- **reuse** busfactory-depot-core lib.rs: module resources follows the class of what it carries (13 items). Items (1): resources
- **reuse** busfactory-depot-core lib.rs: module tuning follows the class of what it carries (7 items). Items (1): tuning
- **reuse** busfactory-depot-core lib.rs: re-export of resources::ResourceRequest follows the class of what it carries (1 items). Items (1): ResourceRequest
- **reuse** busfactory-depot-core resources.rs: exact CPU and memory arithmetic for reservations and fit checks. Items (13): MIN_MEMORY_BYTES, MIN_NANO_CPUS, NANOS_PER_CPU, ResourceRequest, ResourceRequest::check, ResourceRequest::check_cap, ResourceRequest::fits, ResourceRequest::parse, format_bytes, format_cpu, format_memory, parse_bytes, parse_cpu
- **adapt** busfactory-depot-core seat_reservations.rs: reserved against measured use per class; the sizing statistics the fair-share simulator in RY-05 needs. Items (11): ClassSeatReservation, DEFAULT_DAYS, Distribution, MAX_DAYS, MIN_SAMPLES, SUGGEST_MARGIN, SeatReservationReport, SeatReservationReport::render, SeatReservationSample, percentile, summarize
- **adapt** busfactory-depot-core seats.rs: what each host has reserved and a measured busy window; shared admission reads the same facts. Items (7): BusSeats, LoadHistory, LoadHistory::measured, LoadHistory::record, MEASURE_WINDOW_MS, MeasuredUse, SeatHolder
- **adapt** busfactory-depot-core toolchain.rs: warns when the source pins a toolchain the image lacks; only the container path needs it. Items (2): warning, warnings
- **reuse** busfactory-depot-core tuning.rs: derives timeouts and waits from recorded durations. Items (7): Knobs, Recommendation, Spread, TripTimes, Tuning, spread, tune

## caching-luggage

- **retire (RY-17)** busfactory-depot coordinator/cache.rs: cache upkeep and drop on bus engines. Items (3): Coordinator::cache_drop, Coordinator::cache_status, Coordinator::cache_upkeep
- **retire (RY-17)** busfactory-depot store.rs: per-key cache bookkeeping, bus copies and forgotten buses of the Swarm cache. Items (17): begin_destroy, cache_bytes_by_bus, cache_holder, cache_key_start, cache_overview, check_key_may_run, destroying_keys, finish_destroy, forget_bus_copies, forget_cache_copy, forget_cache_key, forgotten_buses, mark_buses_forgotten, note_cache_bus, note_cache_bytes, settle_cache_key, unforget_buses
- **retire (RY-17)** busfactory-depot-core api.rs: per-key Docker volume caches and staged luggage on buses; native directories or Offrig workspace sync replace them, RY-17 confirms. Items (11): CacheChain, CacheChain::describe, CacheChain::is_long, CacheCopy, CacheDrop, CacheDropped, CacheKeyInfo, CacheLeftover, CacheOverBudget, CacheStatus, StageResponse
- **retire (RY-17)** busfactory-depot-core cache.rs: per-key named Docker volumes for cargo registry and sccache; native directories or Offrig caching replace them. Items (4): CacheMount, KNOWN, keep_volume, plan
- **retire (RY-17)** busfactory-depot-core lib.rs: module cache follows the class of what it carries (7 items). Items (1): cache
- **adapt** busfactory-depot-core luggage.rs: re-export of pack::PackOptions follows the class of what it carries (1 items). Items (1): PackOptions
- **adapt** busfactory-depot-core luggage.rs: re-export of pack::Packed follows the class of what it carries (1 items). Items (1): Packed
- **adapt** busfactory-depot-core luggage.rs: re-export of pack::pack follows the class of what it carries (1 items). Items (1): pack
- **retire (RY-17)** busfactory-depot-core luggage.rs: re-export of unpack::unpack follows the class of what it carries (1 items). Items (1): unpack
- **adapt** busfactory-depot-core luggage/pack.rs: git-aware file selection and secret filtering; reusable as the input digest of a receipt, transfer itself belongs to Offrig. Items (3): PackOptions, Packed, pack
- **retire (RY-17)** busfactory-depot-core luggage/unpack.rs: extracts a staged archive on a bus; Offrig workspace sync or the local worktree replaces it. Items (1): unpack
- **retire (RY-17)** busfactory-depot-runner keep.rs: keeps and syncs state and source between trips through volumes. Items (9): SOURCE_DIR, STATE_FILE, Settings, Settings::from_env, TARGET_DIR, begin, clear_scratch, end, sync

## cli

- **adapt** busfactory-depot backup_cli.rs: CLI entry of backup commands. Items (1): run
- **adapt** busfactory-depot cli.rs: CLI argument type. Items (1): ParcelsAction
- **adapt** busfactory-depot cli.rs: command line surface; actions renamed and staged under the compatibility path of RY-16. Items (8): Action, DepotCli, PassengerArgs, PlatformChoice, RegisterMode, not_built, parse, run
- **adapt** busfactory-depot cli.rs: subcommand group; fleet, guard, yard and cache groups shrink with Swarm removal. Items (7): BusAction, CacheAction, ConfigAction, GuardAction, StateAction, YardAction, doctor
- **adapt** busfactory-depot client.rs: HTTP client of the coordinator, including role leases and reload; the transport survives, Swarm roles go. Items (17): COORDINATOR_URL_ENV, HttpClient, HttpClient::audit, HttpClient::connect, HttpClient::connect_following, HttpClient::lease_role, HttpClient::pending_reload, HttpClient::pointer, HttpClient::post_audit, HttpClient::reload, HttpClient::report_load, HttpClient::roster, HttpClient::send_report, HttpClient::set_bus, HttpClient::set_role, coordinator_url, download_parcel
- **adapt** busfactory-depot commands.rs: renders status, buses, cache and audit lines and stages the workspace; output text moves with the new vocabulary. Items (14): audit_floor_ms, audit_line, bus_lines, cache_lines, describe_lines, disk_figures, dropped_line, list_lines, probe, read_load, run, run_with, stage_workspace
- **adapt** busfactory-depot lib.rs: module cli follows the class of what it carries (16 items). Items (1): cli
- **adapt** busfactory-depot lib.rs: module client follows the class of what it carries (17 items). Items (1): client
- **adapt** busfactory-depot lib.rs: module commands follows the class of what it carries (14 items). Items (1): commands
- **adapt** busfactory-depot lib.rs: module register follows the class of what it carries (4 items). Items (1): register
- **adapt** busfactory-depot lib.rs: module reload follows the class of what it carries (2 items). Items (1): reload
- **adapt** busfactory-depot register.rs: tells the open busfactory session about a job; kept for Wave Factory integration review in RY-02. Items (4): Pending, Pending::after, before, with_registered
- **adapt** busfactory-depot reload.rs: client wrapper that reloads the coordinator config on demand. Items (2): ReloadingClient, ReloadingClient::new
- **adapt** busfactory-depot-core client.rs: the single client trait the CLI, MCP tools and screen call; kept as the Rigyard client contract, calls renamed with RY-04 and RY-13. Items (21): DepotClient, DepotClient::buses, DepotClient::cache_drop, DepotClient::cache_status, DepotClient::cancel, DepotClient::fetch_parcel, DepotClient::fleet_status, DepotClient::force_cancel, DepotClient::images, DepotClient::list, DepotClient::logs, DepotClient::parcels, DepotClient::queue, DepotClient::retry, DepotClient::seat_reservations, DepotClient::stage, DepotClient::status, DepotClient::submit, DepotClient::wait, DepotClient::wait_change, DepotClient::wait_many
- **adapt** busfactory-depot-core defaults.rs: how ordinary commands reach the scheduler; RY-13 opt-in routing starts from it. Items (1): SwitchboardRule
- **retire (RY-17)** busfactory-depot-core fallback.rs: retries a platform any submit against an older coordinator; only matters for a mixed-version Swarm fleet. Items (2): OLDER_COORDINATOR, submit_portable
- **adapt** busfactory-depot-core lib.rs: module client follows the class of what it carries (21 items). Items (1): client
- **retire (RY-17)** busfactory-depot-core lib.rs: module fallback follows the class of what it carries (2 items). Items (1): fallback

## host-probing

- **adapt** busfactory-depot coordinator.rs: accepts host readings used by admission. Items (7): Coordinator::buses, Coordinator::report_disk, Coordinator::report_gpu, Coordinator::report_hardware, Coordinator::report_io_top, Coordinator::report_load, Coordinator::sampling_io
- **retire (RY-17)** busfactory-depot coordinator/drives.rs: reads drive counters through bus engines. Items (3): Coordinator::drive_metrics, Coordinator::read_drives, Coordinator::report_disk_rates
- **adapt** busfactory-depot gpu_probe.rs: reads GPU cards through a container; the local read stays. Items (5): CardQuery, CardQuery::list, DockerCards, is_timeout, run_container
- **adapt** busfactory-depot io_watch.rs: keeps the latest I/O top readings per host. Items (8): IoWatch, IoWatch::expire, IoWatch::fresh, IoWatch::observe, IoWatch::record, IoWatch::sampling, IoWatch::tops, IoWatch::warning
- **adapt** busfactory-depot lib.rs: module gpu_probe follows the class of what it carries (5 items). Items (1): gpu_probe
- **adapt** busfactory-depot-core api.rs: reserved against measured use per host and the fleet status text; becomes the host and admission status. Items (6): BusUse, BusesResponse, FleetStatus, FleetStatus::prometheus, FleetStatus::render, Spread
- **adapt** busfactory-depot-core backend.rs: asks the execution side what it is and what it can take. Items (3): Backend::buses, Backend::fleet_observation, Backend::health
- **reuse** busfactory-depot-core bus.rs: reads and models what a host has and how loaded it is; the host reading Rigyard admission needs. Items (23): Availability, BusLoad, BusLoad::busy_between, BusLoad::from_proc, CpuInfo, DiskInfo, DiskInfo::below_floor, DiskInfo::shortfall, EngineInfo, GpuCard, GpuProbe, GpuProbe::from_query, Gpus, Gpus::is_none, Hardware, Hardware::threads, LoadReport, MemoryInfo, StorageDevice, StorageKind, availability_reason, disk_from_labels, parse_cards
- **retire** busfactory-depot-core drive_life.rs: SSD wear estimates from smartctl for fleet hosts; unrelated to admission, parked outside the Rigyard core (candidate to carry as an optional doctor check). Items (22): Basis, DAY_MS, DriveKind, DriveLife, DriveLife::describe, DriveLife::warning, DriveLife::years_text, DriveReading, FULL_WEEKS_NEEDED, MIN_WEAR_PERCENT, Outlook, Rated, RatingSource, Sample, WARN_BELOW_YEARS, WEEK_MS, assemble, choose_rating, outlook, parse_smartctl, prometheus_lines, weekly_writes
- **reuse** busfactory-depot-core hardware.rs: reads CPU, memory, storage and GPU facts from /proc and /sys; needed for local host probing. Items (9): Hardware::bounded, cpu, gpu_names, memory_available_bytes, memory_bytes, read, smbios_memory, storage, virtualized
- **adapt** busfactory-depot-core io_attribution.rs: attributes disk I/O to processes and detects plateaus; useful for reduced-protection reporting, trimmed to the local host. Items (15): DiskRate, IoSnapshot, IoTop, IoTop::between, IoTop::describe, IoUser, Plateau, Plateau::active, Plateau::end, Plateau::observe, PlateauChange, disk_rates, disk_totals, group_totals, read_snapshot
- **adapt** busfactory-depot-core journal_disk.rs: fsync and I/O pressure checks of the journal disk; the journal stays SQLite so the check stays useful. Items (14): DiskVerdict, FsyncStats, Ranked, VolumeProbe, WARN_IO_PRESSURE_PCT, WARN_P99_FSYNC_MS, choose, describe, fsync_stats, judge, measure_fsync, parse_io_pressure, parse_io_pressure_avg10, rank
- **adapt** busfactory-depot-core lib.rs: module io_attribution follows the class of what it carries (15 items). Items (1): io_attribution
- **adapt** busfactory-depot-core lib.rs: module journal_disk follows the class of what it carries (23 items). Items (1): journal_disk
- **retire** busfactory-depot-core lib.rs: module drive_life follows the class of what it carries (22 items). Items (1): drive_life
- **reuse** busfactory-depot-core lib.rs: module bus follows the class of what it carries (33 items). Items (1): bus
- **reuse** busfactory-depot-core lib.rs: module hardware follows the class of what it carries (9 items). Items (1): hardware
- **reuse** busfactory-depot-core lib.rs: re-export of bus::Availability follows the class of what it carries (1 items). Items (1): Availability
- **reuse** busfactory-depot-core lib.rs: re-export of bus::GpuProbe follows the class of what it carries (1 items). Items (1): GpuProbe
- **reuse** busfactory-depot-core lib.rs: re-export of bus::Gpus follows the class of what it carries (1 items). Items (1): Gpus
- **reuse** busfactory-depot-core lib.rs: re-export of bus::LoadReport follows the class of what it carries (1 items). Items (1): LoadReport

## queue-journal

- **reuse** busfactory-depot auth.rs: bearer tokens per principal; clients stay authorized in the architecture contract. Items (6): Principal, Tokens, Tokens::check, Tokens::load, Tokens::load_or_create, Tokens::reports_load
- **adapt** busfactory-depot coordinator.rs: coordinator operation on the queue: submit, status, wait, cancel, retry, reconcile or reload. Items (25): Coordinator::audit_since, Coordinator::cancel, Coordinator::cancel_force, Coordinator::config, Coordinator::events, Coordinator::fleet_status, Coordinator::health, Coordinator::journal_commits, Coordinator::list, Coordinator::logs, Coordinator::open, Coordinator::pending_reload, Coordinator::queue, Coordinator::reconcile, Coordinator::record_stop, Coordinator::release_cancel, Coordinator::reload, Coordinator::retry, Coordinator::run, Coordinator::set_config_path, Coordinator::status, Coordinator::submit, Coordinator::wait, Coordinator::wait_change, Coordinator::wait_many
- **adapt** busfactory-depot coordinator.rs: the single owner of the queue; durable dispatch loop that Rigyard keeps and renames. Items (2): Coordinator, Told
- **reuse** busfactory-depot journal_health.rs: tracks journal write times and warns when they get slow. Items (5): SLOW_WRITE_MS, WriteTimes, WriteTimes::p99, WriteTimes::record, record_heartbeat
- **adapt** busfactory-depot lib.rs: module coordinator follows the class of what it carries (70 items). Items (1): coordinator
- **adapt** busfactory-depot lib.rs: module server follows the class of what it carries (2 items). Items (1): server
- **reuse** busfactory-depot lib.rs: module auth follows the class of what it carries (6 items). Items (1): auth
- **adapt** busfactory-depot server.rs: HTTPS server of the /v1 API with TLS. Items (2): serve, tls
- **adapt** busfactory-depot store.rs: journal of leftover, doubtful and cooling facts; the doubtful rule feeds RY-09. Items (10): clear_leftover, cooling, doubtful_removals, leftover_notes, note_doubtful, note_generation, note_leftover, set_cooling, set_freed, set_leftover
- **adapt** busfactory-depot store.rs: journal read or write of jobs, attempts, logs and intent records; table and column names move with RY-04. Items (16): add_log, clamp_logs, entered_ms, in_states, intent, keep_intent, last_log, list, logs, note_reason, parcels, passenger, passenger_by_key, recent_peaks, remove_log_file, report
- **reuse** busfactory-depot store.rs: SQLite connection, reader pool and record plumbing of the journal. Items (8): Reader, Readers, Readers::get, Readers::new, Record, int, internal, open
- **adapt** busfactory-depot-core api.rs: HTTP body of the /v1 API; keeps its shape, renames passenger, trip and bus to job, attempt and host when RY-04 fixes the schema. Items (11): CancelResponse, HealthResponse, ListPage, ListQuery, LogPage, PassengerEvent, RetryRequest, RetryResponse, SubmitResponse, WaitManyResponse, WaitResponse
- **adapt** busfactory-depot-core api.rs: limit or version constant of the HTTP API; values re-checked when the schema moves. Items (7): API_VERSION, DEFAULT_LIST_LIMIT, MAX_LIST_LIMIT, MAX_LOG_PAGE_BYTES, MAX_WAIT_MS, MAX_WAIT_PASSENGERS, REPORT_FIELDS
- **reuse** busfactory-depot-core api.rs: queue depth, oldest wait and the reason the head waits; RY-13 shows the same facts in the CLI and MCP. Items (4): ProfileQueue, QueueResponse, QueueResponse::build, QueueResponse::warning
- **adapt** busfactory-depot-core backend.rs: job lifecycle call of the launcher: start, observe, list owned, output, stop. Items (6): Backend::create, Backend::inspect, Backend::last_lines, Backend::list_owned, Backend::logs, Backend::remove
- **adapt** busfactory-depot-core backend.rs: keeps an attempt whose outcome is unknown quarantined; RY-09 needs exactly this rule. Items (2): Backend::doubtful, Backend::remember_doubtful
- **adapt** busfactory-depot-core backend.rs: launch specification or observed state; the Swarm service shape is replaced by a process or container attempt. Items (11): FleetObservation, MAX_FLEET_NAME, MAX_TRIPS, PendingReason, ServiceObservation, ServiceSpec, ServiceSpec::labels, ServiceSpec::name, ServiceSpec::seat_reservation, TaskState, TaskState::passenger_state
- **adapt** busfactory-depot-core backend.rs: the seam the queue drives; the Rigyard launcher trait grows out of it without the Swarm only methods. Items (1): Backend
- **reuse** busfactory-depot-core backend.rs: error classes of the launcher seam (unavailable, rejected, unknown) carry over unchanged. Items (3): BackendError, BackendError::new, BackendErrorKind
- **reuse** busfactory-depot-core clock.rs: wall clock behind a trait so deadlines test without sleeping. Items (3): Clock, Clock::now_ms, SystemClock
- **reuse** busfactory-depot-core error.rs: error codes are a stable API surface; add, never rename. Items (6): DepotError, DepotError::new, ErrorCode, ErrorCode::as_str, ErrorCode::retryable, RETRY_AFTER_SECONDS
- **adapt** busfactory-depot-core id.rs: UUID v7 ids sort by creation; renamed to job and attempt ids in RY-04. Items (4): TicketId, TicketId::new, TripId, TripId::new
- **adapt** busfactory-depot-core lib.rs: module api follows the class of what it carries (48 items). Items (1): api
- **adapt** busfactory-depot-core lib.rs: module id follows the class of what it carries (4 items). Items (1): id
- **adapt** busfactory-depot-core lib.rs: module passenger follows the class of what it carries (7 items). Items (1): passenger
- **adapt** busfactory-depot-core lib.rs: module request follows the class of what it carries (23 items). Items (1): request
- **adapt** busfactory-depot-core lib.rs: module state follows the class of what it carries (7 items). Items (1): state
- **adapt** busfactory-depot-core lib.rs: re-export of id::TicketId follows the class of what it carries (1 items). Items (1): TicketId
- **adapt** busfactory-depot-core lib.rs: re-export of id::TripId follows the class of what it carries (1 items). Items (1): TripId
- **adapt** busfactory-depot-core lib.rs: re-export of passenger::Blocker follows the class of what it carries (1 items). Items (1): Blocker
- **adapt** busfactory-depot-core lib.rs: re-export of passenger::BusFit follows the class of what it carries (1 items). Items (1): BusFit
- **adapt** busfactory-depot-core lib.rs: re-export of passenger::BusScore follows the class of what it carries (1 items). Items (1): BusScore
- **adapt** busfactory-depot-core lib.rs: re-export of passenger::PassengerStatus follows the class of what it carries (1 items). Items (1): PassengerStatus
- **adapt** busfactory-depot-core lib.rs: re-export of passenger::Placement follows the class of what it carries (1 items). Items (1): Placement
- **adapt** busfactory-depot-core lib.rs: re-export of passenger::TripStatus follows the class of what it carries (1 items). Items (1): TripStatus
- **adapt** busfactory-depot-core lib.rs: re-export of request::ParcelPattern follows the class of what it carries (1 items). Items (1): ParcelPattern
- **adapt** busfactory-depot-core lib.rs: re-export of request::PassengerRequest follows the class of what it carries (1 items). Items (1): PassengerRequest
- **adapt** busfactory-depot-core lib.rs: re-export of request::Priority follows the class of what it carries (1 items). Items (1): Priority
- **adapt** busfactory-depot-core lib.rs: re-export of state::PassengerState follows the class of what it carries (1 items). Items (1): PassengerState
- **reuse** busfactory-depot-core lib.rs: module clock follows the class of what it carries (6 items). Items (1): clock
- **reuse** busfactory-depot-core lib.rs: module error follows the class of what it carries (6 items). Items (1): error
- **reuse** busfactory-depot-core lib.rs: re-export of error::DepotError follows the class of what it carries (1 items). Items (1): DepotError
- **reuse** busfactory-depot-core lib.rs: re-export of error::ErrorCode follows the class of what it carries (1 items). Items (1): ErrorCode
- **adapt** busfactory-depot-core passenger.rs: status a client sees, with placement fit and blocker reasons; renamed job status. Items (7): Blocker, BusFit, BusScore, PassengerStatus, PassengerStatus::waits_on_cache_key, Placement, TripStatus
- **adapt** busfactory-depot-core request.rs: what a client asks for plus the rules that need no configuration; becomes the job submission with RY-04 fields. Items (23): Alternative, DEFAULT_PIDS_LIMIT, MAX_ARGV_BYTES, MAX_ENV_VARS, MAX_EXTRA_LUGGAGE, MAX_GPUS, MAX_PARCEL_PATTERNS, MAX_PIDS_LIMIT, MAX_REQUIRES, ParcelPattern, PassengerRequest, PassengerRequest::arches, PassengerRequest::arms, PassengerRequest::check, PassengerRequest::seat_reservation, PassengerRequest::similarity_key, Priority, branch_key, is_env_name, is_name, is_safe_relative, is_zero, pr_key
- **adapt** busfactory-depot-core state.rs: the job lifecycle states and legal moves; extended with quarantined and drained in RY-04. Items (7): PassengerState, PassengerState::ALL, PassengerState::as_str, PassengerState::can_become, PassengerState::is_outstanding, PassengerState::is_settled, PassengerState::is_terminal
- **adapt** busfactory-depot-runner coordinator.rs: runner side HTTP calls to the coordinator with retry and resume; reused by a reporting child of the local launcher. Items (11): Coordinator, Coordinator::connect, Coordinator::download, Coordinator::get, Coordinator::post_logs, Coordinator::report, Coordinator::resend, Coordinator::resume, Coordinator::upload, Failure, backoff
- **adapt** busfactory-depot-runner run.rs: the process launcher: spawns the command, limits it, streams output and reports the outcome; the base of the bounded local execution of RY-06. Items (1): trip

## receipts

- **reuse** busfactory-depot audit.rs: journal of what the coordinator and hosts did, with actor and intent. Items (11): Entry, Posted, current_actor, last_start_warning, record, record_intent, record_start, record_stop, set_start_host, since, utc
- **adapt** busfactory-depot coordinator/runner.rs: coordinator end of the runner protocol: manifests, logs, parcels and the final report. Items (10): Coordinator::parcel, Coordinator::parcel_room, Coordinator::parcels, Coordinator::runner, Coordinator::runner_extra_luggage, Coordinator::runner_logs, Coordinator::runner_luggage, Coordinator::runner_manifest, Coordinator::runner_parcel, Coordinator::runner_report
- **adapt** busfactory-depot fleet_report.rs: periodic audit document of reserved against measured, waits and flags; feeds the pilot report of RY-15. Items (17): ArchPassengers, BusReport, CacheRemoval, ContainerLeftover, Flag, FlagKind, FleetReport, FleetReport::lines, IdleReason, LeftoverReport, PassReport, PassengerCounts, QueueReport, RemovalReport, WaitReport, build, collect
- **adapt** busfactory-depot lib.rs: module fleet_report follows the class of what it carries (17 items). Items (1): fleet_report
- **reuse** busfactory-depot lib.rs: module audit follows the class of what it carries (11 items). Items (1): audit
- **adapt** busfactory-depot-core api.rs: saved output files of a job; becomes the artifact list of a receipt. Items (2): ParcelInfo, ParcelList
- **reuse** busfactory-depot-core cache.rs: reads sccache statistics into the receipt; independent of Swarm. Items (3): CacheReport, CacheReport::hit_rate, parse_sccache_stats
- **adapt** busfactory-depot-core lib.rs: module luggage follows the class of what it carries (16 items). Items (1): luggage
- **adapt** busfactory-depot-core lib.rs: module outcome follows the class of what it carries (17 items). Items (1): outcome
- **adapt** busfactory-depot-core lib.rs: module report follows the class of what it carries (24 items). Items (1): report
- **adapt** busfactory-depot-core lib.rs: re-export of outcome::OomEvidence follows the class of what it carries (1 items). Items (1): OomEvidence
- **adapt** busfactory-depot-core lib.rs: re-export of outcome::OutcomeKind follows the class of what it carries (1 items). Items (1): OutcomeKind
- **adapt** busfactory-depot-core lib.rs: re-export of outcome::PassengerOutcome follows the class of what it carries (1 items). Items (1): PassengerOutcome
- **adapt** busfactory-depot-core luggage.rs: manifest and digest of the exact inputs; the basis of the input fingerprint in RY-04 and RY-12. Items (12): EntryKind, LuggageLimits, LuggageManifest, LuggageManifest::check, LuggageManifest::digest, LuggageManifest::file_count, LuggageManifest::new, LuggageManifest::total_bytes, MANIFEST_VERSION, MAX_PATH_BYTES, ManifestEntry, is_digest
- **adapt** busfactory-depot-core outcome.rs: how an attempt ended and the exit codes of the wrapper; becomes the outcome class of a receipt, verdicts stay with Wave Factory. Items (17): CANCELLED, INFRASTRUCTURE, NOT_BUILT, NO_SESSION, OomEvidence, OutcomeKind, PassengerOutcome, PassengerOutcome::exit_code, PassengerOutcome::summary, SESSION_BUSY, SESSION_REFUSED, TIMED_OUT, TRANSPORT, UNKNOWN, UNSCHEDULABLE, VALIDATION, WAIT_EXPIRED
- **adapt** busfactory-depot-core outcome.rs: module outcome::exit follows the class of what it carries (12 items). Items (1): exit
- **adapt** busfactory-depot-core report.rs: runner protocol framing; reused if the process launcher keeps a reporting child, tokens and secret paths revisited. Items (15): CA_SECRET_PATH, DEFAULT_REPORT_RETRY_SECONDS, LogAck, MAX_PARCEL_FILES, PROTOCOL_HEADER, PROTOCOL_VERSION, PassengerManifest, REPORT_LINE_PREFIX, RUNNER_API, RUNNER_PATH, TOKEN_SECRET_PATH, TRIP_ENV, URL_ENV, report_line, verify_report_line
- **reuse** busfactory-depot-core report.rs: log chunk, termination and final report types that already carry what a receipt needs. Items (9): FinalReport, FinalReport::outcome, KeepReport, KeepStart, KeepStart::as_str, LogChunk, LogStream, Termination, parcel_matcher
- **reuse** busfactory-depot-runner spool.rs: spools reports to disk when the coordinator is away so no result is lost. Items (5): Spooled, expire, pending, read, write

## setup-onboarding

- **adapt** busfactory-depot backup.rs: backup, drill, restore and failover of the journal; failover is Swarm era, backup and drill carry over. Items (22): CycleReport, DrillReport, Failover, Manifest, Status, Step, command, cycle, dir_name, drill, drill_container_args, failover_plan, health, latest, overdue, prune, record_drill, restore, run_steps, sh_quote, status, take
- **retire (RY-17)** busfactory-depot bootstrap.rs: plans and applies a Swarm bootstrap with secrets and tokens. Items (9): Bootstrap, Material, Material::ensure, Material::tokens_json, Secret, Step, StepFailure, apply, plan
- **adapt** busfactory-depot connect.rs: writes the client config and switchboard rules; opt-in routing of RY-13 builds on it. Items (12): Check, Check::buses, Check::doctor, Check::probe, Check::spread, ClientSetup, Failure, Files, Row, apply, client_config, switchboard_rules_config
- **adapt** busfactory-depot doctor.rs: checks and fixes the setup; the check list is rewritten for Rigyard but the framework stays. Items (6): Report, examine, fix_bus, fix_reload, record_fix, run
- **adapt** busfactory-depot executor.rs: runs setup checks against the fleet. Items (2): ClientCheck, FleetExecutor
- **retire (RY-17)** busfactory-depot join.rs: joins a machine to the Swarm; Offrig setup replaces it. Items (2): JoinSpec, join
- **adapt** busfactory-depot lib.rs: module backup follows the class of what it carries (22 items). Items (1): backup
- **adapt** busfactory-depot lib.rs: module connect follows the class of what it carries (12 items). Items (1): connect
- **adapt** busfactory-depot lib.rs: module doctor follows the class of what it carries (6 items). Items (1): doctor
- **adapt** busfactory-depot lib.rs: module executor follows the class of what it carries (2 items). Items (1): executor
- **adapt** busfactory-depot lib.rs: module restart follows the class of what it carries (4 items). Items (1): restart
- **adapt** busfactory-depot lib.rs: module serve follows the class of what it carries (1 items). Items (1): serve
- **adapt** busfactory-depot lib.rs: module setup follows the class of what it carries (12 items). Items (1): setup
- **adapt** busfactory-depot lib.rs: module setup_config follows the class of what it carries (5 items). Items (1): setup_config
- **adapt** busfactory-depot lib.rs: module trust follows the class of what it carries (3 items). Items (1): trust
- **retire (RY-17)** busfactory-depot lib.rs: module bootstrap follows the class of what it carries (9 items). Items (1): bootstrap
- **retire (RY-17)** busfactory-depot lib.rs: module join follows the class of what it carries (2 items). Items (1): join
- **adapt** busfactory-depot restart.rs: records why the coordinator restarted and restarts it. Items (4): CONTAINER, ConfigChanges, record_intent, restart
- **adapt** busfactory-depot serve.rs: starts the coordinator on the Swarm backend; wired to the launcher instead. Items (1): serve
- **adapt** busfactory-depot setup.rs: plan and apply of onboarding steps; steps rewritten, the plan and apply shape stays. Items (12): Applied, Executor, Executor::execute, Executor::secrets, FleetSetup, Plan, PlannedStep, Question, Stopped, apply, plan, scrub
- **adapt** busfactory-depot setup_config.rs: parses setup settings from files. Items (5): ConfiguredSetup, ConfiguredSetup::from_files, Connect, SetupSettings, SetupSettings::parse
- **adapt** busfactory-depot state_move.rs: moves the coordinator state directory; bears on recoverable rollback in RY-08. Items (3): Moved, move_state, run
- **adapt** busfactory-depot trust.rs: plans which machines the coordinator trusts; project and rig trust of RY-10 builds on it. Items (3): Bus, Trust, plan
- **adapt** busfactory-depot-core api.rs: image aliases and discovery only matter for the optional Docker-compatible execution. Items (2): DiscoveryResponse, ImagesResponse
- **adapt** busfactory-depot-core config.rs: configuration item. Items (1): Reserve
- **adapt** busfactory-depot-core config.rs: coordinator or backup settings; kept where the daemon survives, key names reviewed in RY-16. Items (5): Backup, Reloaded, Server, Server::blob_dir, Server::report_wait
- **adapt** busfactory-depot-core config.rs: loads, validates and discovers the config file; XDG paths and keys migrate under RY-16. Items (12): CONFIG_ENV, Client, DEFAULT_EXECUTION_TIMEOUT_SECONDS, DEFAULT_IMAGE, DepotConfig, DepotConfig::load, DepotConfig::parse, DepotConfig::validate, DepotConfig::with_client_setting, config_path, discover, parse_duration_seconds
- **retire (RY-17)** busfactory-depot-core lib.rs: module probe follows the class of what it carries (15 items). Items (1): probe
- **retire (RY-17)** busfactory-depot-core probe.rs: probes a candidate machine over SSH before it joins a Swarm; Offrig setup replaces it for remote hosts. Items (15): Daemon, HostReport, HostShell, HostShell::run, HostShell::run_with_input, HostShell::tcp_open, HostSpec, HostSpec::validate, INFO_COMMAND, MAX_HOSTS, MIN_DOCKER_MAJOR, PortCheck, Runtime, SwarmRole, probe_host

## swarm-only

- **retire (RY-17)** busfactory-depot bench.rs: pauses a bench host in the Swarm through hooks; the queue for timed runs stays outside Rigyard (see issue 822). Items (5): BenchSpec, hook_script, pause, plain_host, resume
- **retire (RY-17)** busfactory-depot buses.rs: removes a bus from the config and the Swarm. Items (2): remove_from_config, removed
- **retire (RY-17)** busfactory-depot cleanup.rs: janitor for images, stopped containers and volumes on Swarm buses. Items (26): BusDocker, BusDocker::exited, BusDocker::images, BusDocker::keep_volumes, BusDocker::leftovers, BusDocker::read_drives, BusDocker::remove_container, BusDocker::remove_image, BusDocker::remove_volume, BusDocker::stopped_containers, Exited, Freed, ImageInfo, Janitor, Policy, Removed, Resource, SweepReport, after_task, ceiling_entries, fleet_repos, reap_stopped, repo_of, retention_for_ceiling, sweep, trim_images
- **retire (RY-17)** busfactory-depot cleanup_docker.rs: Docker engine adapter of the janitor. Items (5): DockerBus, connect, is_fleet_service, janitor, smartctl_container
- **retire (RY-17)** busfactory-depot coordinator.rs: bus role, roster or luggage staging of the Swarm fleet. Items (10): Coordinator::has_luggage, Coordinator::lease_role, Coordinator::post_audit, Coordinator::refuse_another_coordinator, Coordinator::restage, Coordinator::roster, Coordinator::set_bus, Coordinator::set_role, Coordinator::stage, Coordinator::staging_dir
- **retire (RY-17)** busfactory-depot coordinator/cleaning.rs: runs the janitor pass for Swarm buses. Items (2): Coordinator::cleanup_pass, Coordinator::set_janitor
- **retire (RY-17)** busfactory-depot coordinator/reap.rs: reaps services and buses of the Swarm. Items (1): Coordinator::reap_pass
- **retire** busfactory-depot disk_probe.rs: times candidate volumes for the coordinator journal through containers. Items (6): DEFAULT_PROBE_IMAGE, collect, discover_volumes, probe_args, recommended, run
- **retire (RY-17)** busfactory-depot guard.rs: updates the per bus guard service of the Swarm. Items (9): PAUSED, choose_image, digest_pinned, image_for, material_command, names_of, target, update_bus, update_command
- **retire (RY-17)** busfactory-depot images.rs: builds and pushes bus images to a registry. Items (6): BuildRequest, BuildTarget, Built, build_and_push, choose_builder, with_images
- **retire (RY-17)** busfactory-depot lab_hosts.rs: picks the lab host from the inventory. Items (3): candidates, civil_date, run
- **retire (RY-17)** busfactory-depot lib.rs: module bench follows the class of what it carries (5 items). Items (1): bench
- **retire (RY-17)** busfactory-depot lib.rs: module buses follows the class of what it carries (2 items). Items (1): buses
- **retire (RY-17)** busfactory-depot lib.rs: module cleanup follows the class of what it carries (26 items). Items (1): cleanup
- **retire (RY-17)** busfactory-depot lib.rs: module cleanup_docker follows the class of what it carries (5 items). Items (1): cleanup_docker
- **retire (RY-17)** busfactory-depot lib.rs: module guard follows the class of what it carries (9 items). Items (1): guard
- **retire (RY-17)** busfactory-depot lib.rs: module images follows the class of what it carries (6 items). Items (1): images
- **retire (RY-17)** busfactory-depot lib.rs: module role_lease follows the class of what it carries (11 items). Items (1): role_lease
- **retire (RY-17)** busfactory-depot lib.rs: module roster follows the class of what it carries (11 items). Items (1): roster
- **retire (RY-17)** busfactory-depot lib.rs: module swarm follows the class of what it carries (18 items). Items (1): swarm
- **retire (RY-17)** busfactory-depot removal.rs: stuck bus removal detection. Items (2): STAMP, is_stuck
- **retire (RY-17)** busfactory-depot role_lease.rs: time limited bus role leases through Swarm node labels. Items (11): Held, MAX_LEASE_SECONDS, RoleLeaseChange, bus_changed_by_hand, ensure, grant, held, label_set, lapse, pending_labels, release
- **retire (RY-17)** busfactory-depot roster.rs: standing and role changes of Swarm members. Items (11): BusChange, Difference, Member, RoleChange, Standing, Standing::as_str, all, config_differences, seed, set, set_role
- **retire (RY-17)** busfactory-depot swarm.rs: Docker Swarm implementation of the Backend trait and its helpers; retirement is decided in RY-17. Items (18): FleetService, PASS_WAITS, PassWaits, PassWaits::total, SwarmBackend, SwarmBackend::check_image, SwarmBackend::drop_label, SwarmBackend::explained_buses, SwarmBackend::fleet_services, SwarmBackend::new, SwarmBackend::with_bus_engines, SwarmBackend::with_bus_roles, SwarmBackend::with_call_timeout, SwarmBackend::with_manager_takes_passengers, SwarmBackend::with_reserve, SwarmBackend::with_stale_limit, held_back, not_taking_passengers
- **retire (RY-17)** busfactory-depot-core api.rs: bus removal and sweep reporting for Swarm nodes, no equivalent on a single host. Items (5): FleetLimits, GoneBus, GoneBus::describe, LastSweep, Reapable
- **retire (RY-17)** busfactory-depot-core backend.rs: Swarm manager behaviour: node labels, eventually consistent reads, pulls, work volumes or leftover containers. Items (13): Backend::calls, Backend::drop_node_label, Backend::leftovers, Backend::not_yet_listed, Backend::other_coordinator_services, Backend::placement_wait, Backend::prepull, Backend::remove_container, Backend::restore_node_label, Backend::set_bus_roles, Backend::settle_work_volumes, Backend::stale_reads, Backend::take_slowest_call
- **retire (RY-17)** busfactory-depot-core backend.rs: Swarm service label, secret or naming rule. Items (8): GPU_RESOURCE, LABEL_FLEET, LABEL_MANAGED, LABEL_PASSENGER, LABEL_TRIP, SecretMount, looks_like_another_coordinator, service_name
- **retire (RY-17)** busfactory-depot-core backend.rs: image pull and leftover container records of Swarm buses. Items (2): Leftover, Pull
- **retire (RY-17)** busfactory-depot-core config.rs: Swarm fleet, bus role, engine address, cleanup, cache or image configuration with no meaning on one host. Items (13): Bus, Cache, Cleanup, DeriveReserve, DiskGroup, DiskUse, Fleet, Fleet::holds_back, Forge, Image, ReapMode, Role, unknown_image_alias
- **retire (RY-17)** busfactory-depot-core config.rs: bus role, fleet image or multi-coordinator handling of the Swarm fleet. Items (9): DepotConfig::any_arch, DepotConfig::bus_roles, DepotConfig::coordinator_eligible_failure, DepotConfig::is_control, DepotConfig::reloaded, DepotConfig::select, DepotConfig::set_bus_role, DepotConfig::where_from, DepotConfig::with_fleet_images
- **retire (RY-17)** busfactory-depot-core defaults.rs: shipped fleet defaults for Swarm hosts, joins, registry and guard service. Items (16): Coordinator, FleetDefaults, FleetDefaults::export, FleetDefaults::layered, FleetDefaults::load, FleetDefaults::pauses_during_benchmark, FleetDefaults::reserve_for, FleetDefaults::unanswered, Guard, HostClass, HostEntry, ImageAlias, Join, Registry, Reserve, SHIPPED
- **retire (RY-17)** busfactory-depot-core fleet_watch.rs: watches Swarm node labels and bus health transitions. Items (10): BusEvent, BusWatch, BusWatch::observe, Degraded, REPEAT_WARN_MS, degraded, guard_without_label, labels_to_restore, silent_buses, without_expected
- **retire** busfactory-depot-core journal_disk.rs: probes a candidate journal volume through a container; a local SQLite file needs no volume ranking. Items (9): ContainerMount, PROBE_MOUNT, PROBE_SCRIPT, ProbeReading, iscsi_backing_paths, parse_container_mounts, parse_probe_output, probe_from_reading, shared_with
- **retire (RY-17)** busfactory-depot-core lab_host.rs: chooses the lab host from an inventory of Swarm machines; Rigyard selects targets through admission. Items (22): Busy, Candidate, Choice, DockerInfo, Exclusion, HostEntry, HostPolicy, HostProbe, Inventory, Inventory::from_toml, Inventory::policy, LabNeeds, Refusal, choose, cpuset, env_lines, exclusion_active, host_probe, lab_needs, parse_busy, parse_cpuset, parse_docker_info
- **adapt** busfactory-depot-core lib.rs: module config follows the class of what it carries (53 items). Items (1): config
- **retire (RY-17)** busfactory-depot-core lib.rs: module backend follows the class of what it carries (49 items). Items (1): backend
- **retire (RY-17)** busfactory-depot-core lib.rs: module defaults follows the class of what it carries (17 items). Items (1): defaults
- **retire (RY-17)** busfactory-depot-core lib.rs: module fleet_watch follows the class of what it carries (10 items). Items (1): fleet_watch
- **retire (RY-17)** busfactory-depot-core lib.rs: module lab_host follows the class of what it carries (22 items). Items (1): lab_host
- **retire** busfactory-depot-core lib.rs: module slow_pass follows the class of what it carries (2 items). Items (1): slow_pass
- **retire** busfactory-depot-core slow_pass.rs: timing of a slow coordinator pass against the Swarm manager. Items (2): SlowPass, SlowPass::detail

## test-support

- **reuse** busfactory-depot-core clock.rs: test clock for deadlines without sleeping; also the logical clock for replayed traces. Items (3): FakeClock, FakeClock::advance, FakeClock::at
- **adapt** busfactory-depot-core fake.rs: in-memory backend for coordinator tests; becomes the fake launcher for admission and replay tests. Items (41): FakeBackend, FakeBackend::add_bus, FakeBackend::add_bus_info, FakeBackend::add_foreign_service, FakeBackend::api_calls, FakeBackend::assign_gpus, FakeBackend::containers_removed, FakeBackend::creates, FakeBackend::delay, FakeBackend::doubtful_buses, FakeBackend::fail_next_create, FakeBackend::fail_pulls, FakeBackend::finish, FakeBackend::forget_doubtful, FakeBackend::halt_after_removing, FakeBackend::has_service, FakeBackend::labels_dropped, FakeBackend::lose_service, FakeBackend::new, FakeBackend::pull_calls, FakeBackend::pulls, FakeBackend::push_log, FakeBackend::refuse_container_removal, FakeBackend::removals, FakeBackend::remove_bus, FakeBackend::resume_removals, FakeBackend::set_availability, FakeBackend::set_disk, FakeBackend::set_gpus, FakeBackend::set_label_present, FakeBackend::set_leftover, FakeBackend::set_not_yet_listed, FakeBackend::set_removals_fail, FakeBackend::set_stale_reads, FakeBackend::set_stalled, FakeBackend::set_task, FakeBackend::set_unavailable, FakeBackend::spec, FakeBackend::stick_removal, FakeBackend::unstick_removal, FakeBackend::work_settles
- **reuse** busfactory-depot-core fake_client.rs: in-memory client for CLI, MCP and screen tests. Items (13): FakeClient, FakeClient::add_parcel, FakeClient::dropped, FakeClient::new, FakeClient::older_coordinator, FakeClient::push_log, FakeClient::refuse, FakeClient::set_bus, FakeClient::set_buses, FakeClient::set_cache, FakeClient::set_outcome, FakeClient::set_state, FakeClient::set_unavailable
- **adapt** busfactory-depot-core lib.rs: module fake follows the class of what it carries (41 items). Items (1): fake
- **reuse** busfactory-depot-core lib.rs: module fake_client follows the class of what it carries (13 items). Items (1): fake_client

