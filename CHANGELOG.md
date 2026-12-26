# Changelog

All notable changes go here, newest first. The section for a version is what the release workflow
uses as the release notes, so every release needs its entry before it is merged into `release`.

## [Unreleased]

### Worth knowing before you upgrade

* The exit codes of `busfactory route run` and `route resume` changed for every route, not only live ones. They exit with the lead's code only when the journey completed, and otherwise with 6 when it was refused or never started, 7 when it was cancelled, 9 when it needs a person and 10 when it failed. A held or a failed route could end with 0 before, so a script or a CI step that took 0 for "it ran" goes red now and should look at the code. A missing approval still exits with 2.

### Added (live CLIs, #800)

* A route can run its stops in live Claude Code CLIs, many journeys at once, with one tab each in the terminal UI ([docs/LIVE.md](docs/LIVE.md)). A stop asks for it with `live = true` on `runtime = "cli.claude"`, and an optional `[live]` table takes `permission_mode` (`default`, `accept_edits`, `plan` or `dont_ask`) and `mcp` (`depot_read`, `depot_submit`). A mode that skips the checks, extra arguments, other MCP servers and environment have no key. A route without live stops keeps its plan and its hash.
* A route with live stops starts only after a person approved exactly that version of it at a keyboard, with `busfactory route approve <name>` or the question `route run` asks. The approval is bound to the project path and the plan hash. A changed prompt, driver, gate, mode, tool or path asks again. Without a terminal the start is refused and names the command, over MCP too.
* A tab shows the stops, the CLIs with state, time, tokens and cost, the questions that wait and the screen of the chosen CLI as plain text. `Ctrl+]` gives a CLI the keyboard and takes it back, `a` answers the CLI that asked, `f` and `x` fail or stop one stop, `w` closes. Whatever ends something or goes on with something asks first with the harmless button chosen, and only the arrows and `Enter` choose otherwise, never a letter. What a key does in a tab changes only through a key I pressed: a tab, a chosen row, an answer line and the keyboard stay where they are when a CLI or a journey ends, and say so. With two or more journeys the last tab is an overview of all of them.
* `limits.max_live_journeys` (default 4) and `limits.max_clis_per_account` (default 4) are new, as is `limits.max_project_entries` (default 500000), how many files and folders are looked through for the approval (from the user's `config.toml` only), and CLIs count in `limits.max_concurrent_shifts` too. The limits hold across busfactory processes of the same user, and two stops that may write never share a checkout.
* Every CLI gets one MCP server of its own, `busfactory mcp --journey-link <file>`, that reaches only its own journey and goes away with the CLI.
* After a restart or a crash nothing goes on by itself. One yes in the tab, which names the limits on the cost and what was spent, goes on with every CLI in its own old session, and a task or a result that arrived is never sent twice. The facts are in `clis-<attempt id>.jsonl` beside the scheduler's journal.
* `busfactory route ps` lists the journeys going now, `busfactory route stop <journey>` stops one, and `busfactory route run|resume --headless` is the one way to run live stops as the headless child.
* `live.json` next to a journey's journal holds what the tab shows (no prompt, no screen text, no token), `execution_status` has an optional `clis` field built from it, the hook events of a CLI go into the trace, and `busfactory_trace::otel_cli::to_otlp` maps the same rows to OTLP spans.
* The approval screen shows the gates and the hooks and permission rules of the project first, quotes every text from a file in a frame without control or invisible characters, and says what really holds for each stop. The approval covers what Claude Code loads from the project (`.claude/`, `.mcp.json`, `CLAUDE.md`), from the folders above and below it and, in a git worktree, from the main checkout, and asks again after a change. A key or a shape busfactory does not know is shown as it is.
* A live stop keeps its driver's tools, permission mode, model and instructions. `[live] max_cost_usd` ends a journey by Claude Code's own cost estimate and a driver's `max_cost_usd` its stop, over all tries and across a restart. Both are checked after each message, so every working CLI can go over by one. What was spent is in the journal of the CLIs, and a journey with a limit is not resumed when it can't be read there.
* The approval question repeats the gates, hooks and permission rules right above it, also those that skills, agents and commands bring along, and takes no yes while a gate or a hook was not on the screen. A route with live stops refuses a gate of more than 200 lines or 8 KiB.
* A `route run` without the terminal UI whose next stop needs a new approval says so, ends with 9 and can be resumed. `route ps` lists it with the reason and has `--json`, and `execution_status` has an optional `waits` field. The resume command that `route run`, `route resume` and `route ps` print works as it is, with an `--approve` for every stop that waits.
* Quitting while CLIs work asks once, SIGTERM and SIGHUP end the terminal UI and its CLIs, and `d` in a tab discards an interrupted journey. When `y` can't go on with one, its tab says why, and in a window too small to show the cost it asks for a bigger one. A long answer scrolls, so I see the end of what I type.

### Added (OTLP export of live journeys, #800)

* A journey of live CLIs can send its spans to an OpenTelemetry receiver (docs/OTEL.md). It is off. It turns on only with `OTEL_EXPORTER_OTLP_ENDPOINT` (and `OTEL_EXPORTER_OTLP_HEADERS` for credentials) in the environment of the busfactory process, never from a project's files, and the address has to be https or on this machine. A journey goes out once, when it ends, as one trace with a span for every CLI: names, times, states, counts, tokens and cost, and never a prompt, an answer, a file, a path or a header. The export runs on its own thread behind a bounded queue with a 3 second timeout, a receiver that is down or slow costs one line in the log and nothing in the run, and quitting waits at most 5 seconds for what is queued. The failure label of a CLI loses paths and control characters before it is sent. `busfactory_otel` gains `Destination::from_env` and `Exporter`. Nothing is sent for the older route spans yet.

### Fixed (live CLIs, #800)

* A window made narrower after wide text (CJK, emoji) could panic the screen parser, end the reader thread and leave the CLI blocked on a full terminal for good. The parser crate is now vt100 0.18.1, which has no panic in 60,000 seeds of random output and resizes where 0.15.2 had about 2,200, and the screen buffer catches a panic from any input, resize or read anyway: it rebuilds a blank buffer of the same size, and the output keeps being drained. A zero-sized window is a one-cell window. The caught panic prints nothing, so the terminal UI is not restored under a running screen. The bump also moves `unicode-width` to 0.2.3 for the whole workspace.
* Dropping a running CLI, which is what closing the terminal window does, left a CLI's child that had left the session running. The drop now asks the Linux helper to end the tree and waits up to a second for it before the group kill, and on macOS sweeps the tracked tree first. `stop` also gives the helper three seconds before the group kill instead of killing the helper mid-sweep. What cannot be caught: on macOS a descendant that forks and loses its parent within one 50 ms sample, and a process of another user. A pid is only taken for ours when its start time (one-second resolution) matches.
* `stop` returned while the CLI's folder was still being removed and its reader thread and process sampler were still open, which made `pty_800` fail in about a quarter of the runs. A CLI now counts as ended only after its tree, sampler, reader and folder are gone.

### Fixed (cost limits, #800)

* The limit on the cost that I typed in the MCP confirmation form was only checked and then ignored, in 0.4.2 too: the run got all that was left of `--max-cost-usd`. Now `route_run`, `driver_run` and `journey_resume` get the smallest of the typed number, what is left of the cap and `limits.max_cost_usd`, and their answer says which as `max_cost_usd`.
* That limit, like `BUSFACTORY_MAX_COST_USD`, now holds for the whole run. Before, every driver had it for itself, a driver's own higher `max_cost_usd` went past it, and live CLIs didn't know it. It is kept with the journey, so a resume can lower it and never raise it.
* Runs that start at the same time can't go past `--max-cost-usd` together any more. Each one's limit is kept for it until it ends, then what it didn't spend is free again. Without a typed number a run gets its share of what is left, by the slots of `--max-concurrent-executions` it takes, so with 4 slots the first of them gets a quarter. With one slot, the default, nothing changes. A run that was killed counts for all it was given.
* The MCP form, the approval screen, `y` and `route run` say what a limit on the cost can stop in this route. They name the headless Claude Code stops, which can go over by the whole stop, and the Codex and Gemini stops, which report no cost and can't be stopped by it. The refusal of a spent cap says what is held for a killed run, and a resume over its limit says what was spent before. A killed run that went over its limit counts with what it really spent.
* `y` doesn't go on with a live journey that went on with `--headless`, since the terminal UI doesn't count what headless stops cost. The tab shows the `route resume` command, which does.
* The cost in `execution_status` is that of the whole run once it ended, not only the lead's, and the `SessionEnd` line of `run --json` has it as `cost_usd`.

### Changed (depot)

* A job runs on whichever bus is free, amd64 or arm64, unless it asks for a CPU type (#805). `run`, `submit`, the MCP `depot_submit` tool and the switchboard now make the portable passenger `--platform any` made, with no flag needed, so `--image rust` no longer means amd64 only. A job is tied to one arch when it passes `--platform amd64` or `arm64`, its profile names one, it asks for a GPU, or it names an arch alias such as `rust-arm64`. An image with no partner for the other arch runs on its own arch with one line on stderr (the `note` of the MCP result), never refused. Required labels, cache keys, parcels, disk and `--class` work as before. Against a coordinator older than this one the client falls back to the old single-arch request and says so; an explicit `--platform any` still stops with the error. A build whose output is arch-specific has to pass `--platform`, and a profile without `platform` is portable now, so one whose output is a binary for one arch needs `platform = "amd64"` or `"arm64"` before clients are upgraded. Naming a CPU type with a paired image picks the partner for that type, by flag or profile (`--image rust --platform arm64` runs `rust-arm64`), and an alias that names the other arch itself is still refused, a family with only `pw-amd64` and `pw-arm64` resolves too, and `--platform any` over a profile that names an arch still makes the portable job. A warm cache on a bus that can never hold the job no longer holds it back. A job with a warm cache on both arches takes the free warm bus instead of waiting for the first one, the toolchain warning checks both images of a pair, and the queue says when one arch can never hold a job. Operators will see arm64 buses take jobs that used to wait for amd64.

### Fixed (depot)

* `busfactory depot run` no longer ends with "cannot reach the coordinator" when more uploads start together than `limits.max_concurrent_staging` allows. The coordinator used to answer `quota_exceeded` and close the connection while the client was still sending a big body, so the client saw a broken send and never read the answer (#801). The client now asks first with an empty request, waits with a backoff for up to a minute while the slots are busy and ends with `quota_exceeded` and the limit if they stay busy, and after a broken send it asks again before it reports the coordinator as unreachable. The coordinator reads and drops the body of a refused upload (up to the luggage limit) so older clients get the answer too, and a waiting client now asks again at least every second. Luggage that is already staged is answered without a slot and is not sent again. A refused body is read for at most 30 seconds, and for at most 8 connections at a time. A real network failure keeps its message. Older clients work against the new coordinator, and the new client works against a 0.4.2 coordinator, which only lacks the shortcut for luggage it already has.

* `busfactory depot guard update <bus>` is now one `docker service update` that carries the image and only the secret and configs the guard is missing, read from `docker service inspect` first, so a guard that already has them gets no secret or config flag at all. It used to take the token and both configs off in three calls with the output thrown away and then add them back, and when one removal failed the last call was refused with "config references 'depot-ca' and 'depot-ca' have a conflicting target" and the guard was left with its old image and no token or config, restarting every five seconds (#796). A refused update now changes nothing and prints Docker's error, and the command waits up to two minutes for the new guard to come up and fails with the task's error when it does not. Updating to the image a guard already runs is done as soon as its task is running, because Swarm sets no update status when nothing has to change, and the command leaves the guard's env alone when it is already right, so a repeat changes nothing. Only a bus that is paused or drained returns at once, with a line saying the guard starts when the bus is resumed (and `guard update` then says it will run the image, not that it does); a task that stays Pending on an active bus (no room, say) is waited for and fails with the task's error, and a bus that is down fails with that reason. `join` hands the same text to the manager's login shell, so it no longer relies on word splitting (zsh does not split) and shows an inspect error unless the service does not exist. `join` also no longer hangs when the new machine cannot pull the guard image: the guard is created detached, the wait is bounded, and the failure shows the task's error (#798). A guard the old command left without its token or config is healed by running `guard update` again. A secret or config attached at another path than the guard expects stops the command before it changes anything.

### Fixed (dependencies)

* wasmtime, which runs WASM parser extensions when busfactory is built with the `wasm` feature, moved from 36.0.24 to 36.0.25 for RUSTSEC-2026-0691 and RUSTSEC-2026-0693. I found no way to reach either from busfactory.

## [0.4.2] - 2026-12-25

The fleet copes with a slow manager and a full disk: passengers keep starting when Docker takes seconds to answer, and a bus that runs out of disk is held before it breaks. Update the coordinator first, then the guards one bus at a time, then the clients. Look at `busfactory depot buses` after each guard: a bus below the free-space floor is held from then on.

### Fixed (depot)

* `depot run --register` no longer fails now and then with "a client named busfactory-depot is already connected". That was its own check a moment earlier, and it waits up to two seconds for it to be gone.
* `busfactory depot reload` now asks the coordinator over its API, so it works from any client without a Docker CLI, and prints the keys that changed and the ones that need a restart (#772).
* `busfactory depot run` prints `running on <bus>` with the bus's name when a passenger starts, and prints a queued passenger's reason again when it changed, at most every 30 seconds (#774).
* A bus now reports how full its Docker disk is, `buses` shows it, and a bus below the free-space floor is held and the queue says `waits for disk on <bus>` (#771, #773). The floor is 10% of the disk or the byte floor, so after a guard update a big disk with less than 10% free is held too: `busfactory doctor` has a `disk-floor` check, and docs/depot/OPERATIONS.md says how to update the guards one bus at a time.
* `limits.disk_floor_bytes` no longer has a fixed default: unless you set it, the floor is the smaller of 20GiB and a quarter of the disk, so a small bus is no longer drained for good (#771).
* A disk budget under `[buses.<name>]` is found even when another table of the same bus holds only a role, and `buses` shows it right after a reload (#770).
* A queued passenger's reason says what it really waits for, and it is not rewritten while only the free bytes of a disk move (#775).
* A passenger that only fits a bus in maintenance waits queued until the bus is checked in again, where it used to end as unschedulable (#766).

### Added (depot)

* A bus can report the lifetime reads, writes, wear and years left of its disks (#764). It is off until the bus sets `drive_counters = true` and `fleet.smartctl_image` names an image pinned by digest, and `buses`, the bus detail screen, the periodic report, `/metrics` and `doctor` show it.
* `busfactory depot buses` says who holds the seats on each bus and shows the measured cpu use next to the reserved share (#767).
* `busfactory doctor --depot` has a `disk-floor` check that warns for a bus held under the free-space floor and names the buses that send no disk figures yet.

### Changed (depot)

* `busfactory depot yard maintain <bus>` drains the bus: it takes no new passengers, the ones riding there finish, and the label comes off when the last one is done. `--now` keeps the old immediate behaviour (#765).
* The commands that take a bus name ignore letter case, and a name nothing knows is answered with `not_found` and the names that exist, without writing anything (#768).
* Every Docker call of a reconcile pass has a time limit (`limits.docker_call_timeout_ms`, 5000), so one slow call no longer holds the whole pass, and `status` shows `stale reads` when an old answer was used (#776). A read of the manager is not cancelled at the limit: it finishes in the background and its answer is used when it lands. A manager whose calls take 7, 20 or 60 s places passengers, only slower.
* Nothing is placed unless the four answers started within `limits.manager_stale_seconds` and the service and task lists started after this coordinator's last create, remove or label change (#776). The queue reason is kept, `status` shows the wait, and `waits for an answer from the manager` is journalled only after a minute. `limits.manager_stale_seconds` is 150 now (it was 30), and the fleet turns unhealthy in `health`, `buses` and `status` when no usable answer is left or a read fails.
* `yard maintain` waits at most ten pass budgets for a running pass and then answers `coordinator_unavailable` without changing anything; `--now` does not wait (#765).
* The janitor runs in its own loop and never touches a container of a passenger that is outstanding, so a slow removal no longer holds a pass (#776). The lists that ask Docker for sizes keep their 120 s limit.
* The other reads of one service (list secrets, inspect, its tasks, the bus list of a create) wait up to 75 s and are no longer cut at 5 s, so passengers start and finish on a manager whose calls take 7 s; a passenger whose service was created after the list started is not judged missing on that list; docker info is read once per pass, and the wall time a pass itself waits for reads no longer counts toward the `control plane degraded` hold, while `p50` and `p95` stay real pass durations (#776). A passenger is judged gone on any list that started after its create, so a service that vanished settles on a manager with 7 s calls; a cancel, stop or timeout waits up to 150 s for a task list that started after it; answers are renewed in the background so the fleet stays healthy during a long pass. A create, secret, label or remove write is no longer cancelled at the call limit: it goes on in the background, once per name, and a create that was lost is looked up by name before it is repeated. The janitor reads the journal again before each removal. `remove` and `inspect` always ask for a fresh task list, and `reload` says that `limits.docker_call_timeout_ms` and `limits.manager_stale_seconds` need a restart (#776, #772).

### Fixed

* `install.sh` checks the macOS signature of the staged binary and signs it ad hoc only when it does not verify, so an install no longer leaves a program that macOS kills at start (#769).

### Added

* `busfactory doctor` has a `signature` check on macOS that fails and names the program when its code signature does not verify, with the `codesign` line that fixes it (#769).

### Changed

* An unknown key in `config.toml` now lists every unknown key with its line and the closest known name, instead of stopping at the first one (#790).
* `busfactory doctor` has a `config folders` row that names folders in the config directory busfactory does not read. It is a warning and does not change the exit code.

## [0.4.1] - 2026-12-25

The depot fleet gets better at using the machines it has: a bus that only looks busy takes passengers again, a passenger can run on either architecture, and the fleet says where its time, disk and memory go. This is not a normal upgrade, because every name changed (see Changed). Stop the fleet and convert its journal and config while it is down: this release does not read the files of 0.4.0 and never changes them. Then start the coordinator, then the guard and runner images, then every client, because the new coordinator refuses a client, a guard or a runner from an earlier release. Only after that use `--platform any`, `platform = "any"` or `--class` (docs/depot/DEPLOY.md).

### Changed

* Everything busfactory writes to disk carries a version number that went up in this release (#763): the session graph (schema 2, with its commit log and message files), the route journal, the plan (`manifest_version` and the compiler marker 2), the trace envelope (schema 3), the `.busfactory` bundle (format 2), the consent preview and the journey manifest. A file from an older release is refused with one sentence that names it and says it can't be continued. It is never changed or deleted. A newer one still says it is newer, and session lists, shift tables and bundle listings skip or mark an old entry instead of failing as a whole.
* BusFactory has one vocabulary now, the transit words on `docs/LEXICON.md` (#763). There are no aliases, no hidden old commands and no config key that reads an old spelling: the old names are gone from the commands, the tools, the settings, the folders and the files. Names that belong to Docker, git, Causl, MCP or another program's files are untouched.
* The depot is called `depot` everywhere: `busfactory depot <action>` (the old first argument with two dashes is gone), the `busfactory-depot`, `busfactory-depot-core` and `busfactory-depot-runner` crates, the `depot-runner` binary, the `/depot` screen, `docs/depot`, the `DEPOT_*` variables, the `depot_*` MCP tools and metrics, `~/.config/depot`, the `.depot/` folder in a work volume, and every image, service, volume, secret, config, container and label (`depot.*`, `depot-*`, `/run/secrets/depot-*`). `depot-` is one character longer than the old prefix, so a fleet name can have at most 19 characters now.
* On the depot side a machine is a bus and the group of them is the fleet (`[fleet]`, `[buses.<name>]`, `fleet.bus_engines`, `/v1/buses`, `busfactory depot buses`). A unit of work is a passenger with a ticket (`ticket_id`, `/v1/passengers`, `busfactory depot passengers`), each try at it is a trip (`trip_id`, `DEPOT_TRIP_ID`), the packed copy of your tree is luggage (`/v1/luggage`), the files it brings back are parcels (`busfactory depot parcels`, `--parcel`, `--require-parcel`), the room set aside is a seat reservation, a bus kept out of placement is in the yard (`busfactory depot yard maintain`), and the rules that send a driver's shell command to the depot are the switchboard (`[[tools.depot_switchboard]]`). The keys that named a node say bus now (`max_bytes_per_bus`, `idle_bus`, `bus_rejoined`), and `busfactory depot tune --seat-reservations` replaces the old reservations flag.
* On the other side the AI identities are drivers (`busfactory driver`, `--driver`, `--drivers`, `driver_*` tools, `drivers/` folders, `driver-memory` in the user data), one run of a driver is a shift (`shift_id`, `BUSFACTORY_SHIFT_ID`, `max_concurrent_shifts`, `max_shifts_per_session`, `resume_shift`), and `/assign` with the `assign_driver` tool hands a driver its assignment. A route is made of stops and connections (`[[stop]]`, `[[connection]]`, `routes/`, the `route_*` tools, `next_stop`, `stop_result`), one go along it is a journey (`journey_id`, `journey_resume`, `execution_status`, `execution_cancel`, `explain_execution`), the route scheduler is `route_scheduler` in `route_list`, the two seats beside the lead are the instructor and the navigator (`[instructor]`, `[navigator]`, `@instructor`, `@navigator`), with the navigator's questions called junctions, the session notes are the logbook (`busfactory logbook`, `logbooks/`, `/logbook`, `logbook_update`), the carry-over between sessions is a transfer (`busfactory transfer`, `transfers/`, `/transfer`), the recurring starts are the timetable (`busfactory timetable print`, `[[timetable]]`, `timetable_print`), and the earlier traces are `recorded_runs_list` and `recorded_runs_inspect`.
* Nothing is read from 0.4.0 and nothing is guessed. A depot journal from an earlier release is refused with "this journal was written by an older release and has to be converted first", the other files that carry a version number say the same in one sentence, and none of them is changed or deleted. The depot HTTP API wants the header `depot-protocol: 3`, so an older client, guard or runner is refused loudly. A coordinator also refuses to start while the Swarm holds services of another build that mount a runner secret, so remove the old fleet's services first.
* What you have to move over by hand: a fleet's config and journal, your `config.toml`, route and driver files, and anything in another program that names one of our tools, such as a permission rule in an MCP client, a hook that reads the shift id, or a script that calls a command. An unknown key in the `[tools]`, `[control]` and `[depot]` tables or in the depot config is an error that names the key and the line, and so is an unknown tool name in an allow or deny list, because a rule that is silently ignored would run on your laptop what you sent to the fleet, or allow what you denied. A tool name in a rule of another program matches nothing until you rename it there.
* Some old settings are only warned about or ignored, and that is the dangerous half. In `config.toml` an old table or key outside `[tools]`, `[control]` and `[depot]` gets one "unknown key" warning at start and does nothing: the old tables for the drivers, the instructor, the navigator and the timetable, and the old key for the concurrent run limit, so the limits they set are gone until you move them to the new names. The environment variable that capped concurrent runs in 0.4.0 is ignored without a word: set `BUSFACTORY_MAX_CONCURRENT_SHIFTS`. A hook matcher with an old tool name matches nothing, so the guard it was meant to be never runs. Start now warns once for every matcher of a tool event that names no tool busfactory knows (Claude Code's own tool names and patterns do not count), and once for a matcher that only differs by case, such as one starting with a capital letter, because busfactory's own tool names are lower-case and the warning says the name that would match. It looks only at `[hooks]` in the config files: hooks inside a driver definition get no warning, so read those once by hand too. A damaged `index.sqlite` is set aside as `index.sqlite.damaged` (a second one as `.damaged.1` and so on) and built again, because the index is only a cache.
* The crontab, launchd and systemd entries that the old timetable printer made carry the old flag for the driver and now exit 2, so print them again with `busfactory timetable print` and install the new ones.
* The folders were renamed too (`route-runs` for the saved journeys in the state directory, `driver-memory`, `logbooks` and `transfers` in the data and session directories), and the old ones are left where they are, never read and never moved. The session index `index.sqlite` carries a version now: a file from 0.4.0 is dropped and filled again from the session files by the next `busfactory session list`, and nothing else is lost, because the index is only a cache.
* The saved build caches start cold: the cache volumes are named after the depot now, so the first build for each cache key compiles everything again and the old volumes stay on the buses until you remove them.

### Added (depot)

* The slow reconcile pass warning says where the time went (#734): the tick lock, `health` and the snapshot are timed on their own, the slowest Docker call is named, and the host's io pressure is read. `queue --json` carries the same numbers under `slow_pass`.
* Exited task containers are found on every bus in `fleet.bus_engines` or `cleanup.docker_hosts` (#737). `cleanup.reap` is `report` by default, which only lists them in `buses --json` and `doctor --depot`; `on` removes them, `off` never asks. `cleanup.reap_min_age_minutes` (30) counts from the end of the trip.
* The runner reports `peak_anon_bytes`, the memory peak without page cache, and the derived reserve uses it (#738). Passengers without a profile get a derived reserve too, and `--class NAME` tells `bash -c` passengers apart. A 0.4.0 client can't read a `status` or `list` that holds a passenger with a class, so update every client before the first one. The runner images have to be rebuilt for it.
* `fleet.derive_reserve` is `suggest` by default, and a derived reserve needs `apply` and `fleet.max_memory_overcommit` above 1 (#739). In 0.4.0 an overcommit above 1 was enough, so a fleet that relies on it goes back to full seat reservations with this upgrade until `derive_reserve = "apply"` is set. Set it after the guards are updated. An overcommitted passenger, one with a reserve set by hand included, goes only to a bus with enough `MemAvailable`, and an OOM kill or a memory stall puts its class back to the full limit for 24 hours and keeps overcommit off the bus for an hour. After ten minutes without headroom a passenger goes out at its full limit. The guard images have to be updated for the memory reading.
* When io pressure on a bus stays high, the fleet names who is doing it (#735). The guard samples cgroup `io.stat` and the disk counters only during such a plateau, `buses` shows the three busiest users, and the audit log gets one `io_plateau` pair per plateau. The guard needs the host's cgroup tree mounted read-only for the names; without it only the disk rates come through and `doctor --depot` prints the command.
* `busfactory depot tune --seat-reservations` compares what passengers reserve with what they used and suggests a `reserve_memory` per profile (#740), after at least 10 measured runs and by the same peaks the derived reserve uses. Operators see the whole fleet, everybody else their own passengers.
* `busfactory depot bus role NAME bus --for 45m` is a lease (#743): when the time is up the coordinator puts the role, the standing and the bus label back by itself, after a restart too.
* `--platform any` is now one passenger that carries both images (#742), and the coordinator picks the arch when it places it. In 0.4.0 it sent one passenger per arch and took the first to succeed. `fleet.arch_share` steers how many of them go to an arch. Update the coordinator first and then every client: an older one cannot read a passenger like that.
* `busfactory depot report --json` gathers the periodic audit into one document (#741): reserved against measured per bus with `io_top` and the anonymous memory peak, slow passes with their phase breakdown, leftovers and `reapable` containers, stuck removals now, queue waits against run times, passengers per arch over 15 minutes and the hour, and flags. `idle_bus` fires when a bus ran nothing for 30 minutes while any bus binds on memory or passengers wait, and says which. A coordinator too old to send a field is listed under `unavailable`. `queue` and `doctor --depot` warn when one cache key has 3 or more waiting passengers or its oldest wait passes 10 minutes.
* A profile can say `platform = "any"` (#747): its passengers are portable like `--platform any`, for `run`, `submit` and the MCP tool. `--platform`, `--gpus` and an image with no pair still pin a passenger, and `platform = "amd64"` or `"arm64"` in a profile is a pin. The pair comes from the coordinator's image list, so `--platform any` works from a client without `[images]` too. DEPLOY.md has the update order: coordinator, every client, then the key.

### Fixed (depot)

* A finished passenger is no longer marked "the container did not stop" while Swarm is still removing its service (#736). The note comes after the stop grace (120 s) and goes once the removal is confirmed. The metric `depot_stuck_removals_total` is now the gauge `depot_stuck_removals`, so a dashboard has to follow the new name, and `status` says `stuck removals now N`.
* A bus that comes back under a new swarm id is no longer listed as gone (#744); the audit log gets a `bus_rejoined` entry.
* A busy bus with short CPU stalls takes passengers again (#746): the guard reports the busy share of the CPUs and the limit applies to that instead of the pressure figure, which stays the rule for older guards. Each hold back is one `hold_back_start` and `hold_back_end` pair in the audit log, and the bus detail shows both figures. The guard images have to be updated for it.

## [0.4.0] - 2026-12-24

depot grows from a passenger runner into a work queue for a fleet of machines, set up and run from busfactory itself. The minor number moves because of that, and nothing from 0.3.0 has to be migrated. A fleet that already runs 0.3.0 only needs the new coordinator binary and the new guard images.

### Changed
* depot places heavy work one reading at a time (#700). Every passenger is heavy unless its profile says `disk_use = "light"`, so on a bus that reports its load a heavy passenger now waits for a load reading taken at least 10 seconds after the last heavy placement there. Existing configs get this without changing anything. A passenger whose runner has reported its command's end now reads `collecting`, and settles with the reported exit after `limits.report_settle_seconds` (120).

### Added
* `disk_slots` per bus, `disk_group` and `[disk_groups.<name>] disk_slots` cap heavy passengers per disk (#700). A group that is not declared, `disk_slots = 0`, or a bus with both `disk_group` and `disk_slots` fails when the config loads.
* A route can be pinned to the main screen (#528): `/route pin <name>` and the `pin` argument of `route_show_in_session` keep its stop graph, and a run's live states, beside the prompt. Esc no longer closes it, `/route unpin` does. `F6` gives it the paging keys and `F7` folds it to one line.
* A diagram shown while a route is pinned (`route_show_in_session` without `pin`, or `/route show`) opens above the pinned pane instead of replacing it, and the pinned heading now says `/route unpin` (#539). `tools/tui-gif.sh` turns a recording of the TUI into a GIF.

### Added (depot)

* A fleet of machines behind one coordinator: passengers are admitted in priority and submission order (#600), placement spreads by free room and pressure (#677), and a passenger that cannot be placed says per bus why, with its queue position (#637). Buses say why they are ineligible (#617) and a bus that falls out of the fleet is warned about (#650).
* Setup from the tool: bootstrap the coordinator, CA, tokens and TLS registry (#631), registry trust on every bus (#634), joining buses with guard services and a proof passenger before the label (#635), runner images per architecture approved by digest (#638), and a guided, resumable setup flow with an acceptance record (#647, #651).
* Labels and GPUs: buses carry labels and passengers can require them (#603), a bus can be kept for the passengers that require its label (#720), and passengers request GPUs that buses advertise (#641, #601, #602). A GPU image ships for the fleet (#659, #681).
* Guards report each bus's load and the pressure limits hold passengers back (#667, #683, #693). A bus that sends no load report can be capped with `fleet.unreported_max_passengers` (#723), and the arm64 guard image and its hint are covered (#722). `guard update` finds a bus by its hostname or its `depot.host` label.
* Disk: budgets for the fleet and a cap per passenger (#630), cleanup after every task with a disk ceiling per host (#648), a journal disk probe and ranking (#614), `state move` and `blob_dir` for passenger output (#671, #692), an online backup and a restore drill (#622).
* Caches: named cargo and sccache caches per principal (#640), a saved volume per cache key with one passenger at a time per key, soft affinity to the bus that holds it, a budget, and destruction when a PR merges or closes (#697).
* Reliability: lossless coordinator restarts (#611), stop intents kept in the journal (#672), automatic retry of infrastructure failures (#675), memory starvation stopped in the runner (#676), cancel --force (#619), and a journal that is written by one commit per pass (#666).
* Operations: `doctor` checks carry an id and a fix, and `doctor --fix` runs the safe ones (#688, #694, #710, #730). Bus roles, live config reload (#664, #665), an audit trail (#663), a bus roster (#669), and fleet and queue telemetry from any coordinator (#623).
* The depot screen: a tooltip with the full text of anything cut off (#627), sortable headings and a duration column (#696), passengers registered from the shell (#553, #557), and a bus detail pop-up opened with a double click that shows the node's hardware as a tree (#724).
* `busfactory depot run` derives the platform from the image alias (#636), routes one command to both architectures (#644), takes `--register` (#565), per-trip work volumes at `/work` (#661) and extra worktrees (#632).

### Fixed (depot)

* A passenger that was stuck as running after its container had finished settles (#700, #701), a cancel whose stop never confirms settles (#616), and a passenger that does not start in time goes back in the queue (#626).
* Memory is shown as whole GiB, never KiB (#613).

## [0.3.0] - 2026-12-11

The first release under the `busfactory` name. The rename breaks scripts, so the minor number moves. It is not 1.0: the v1 gate in `docs/V1-GATE.md` is still not passed, and commercial release stays blocked (#280). depot and the desktop app are previews. Read "Not verified" at the end of this section before you rely on anything here.

### Changed

* The command is now `busfactory` (#425), and so is every other name the product had: the crates and packages, the `.busfactory` project folder and bundle extension, the `BUSFACTORY_*` variables, the config, data, state and cache directories, the keychain service, extension ids and `busfactory://` URIs. There are no aliases and no fallbacks: update shell aliases, scripts, MCP client configs (`"command": "busfactory"`, server name `busfactory`), timetable runs (print them again with `busfactory timetable print`) and completions. Release archives are `busfactory-<target>`, the formula is `busfactory`, and on Windows the install directory is `%LOCALAPPDATA%\Programs\busfactory\bin`.
* Nothing from an earlier install is read: start with empty directories, a new project folder and a fresh sign in (`busfactory account add`).
* The `plan_hash` of a plan-only route changes, because the plan quotes the command: save any `--locked` plan again.
* `route run` goes through the scheduler and a journal (#427): `[approvals]` holds a stop until `route resume --approve`, a vendor CLI stop runs through its installed extension, and a chain's `on_fail = "retry:N"` still reruns the stop before it, asking its approvals again.

### Added

* Routes: a compiler with `route plan --dry-run` and a stable plan hash (#283), `.busfactory` bundles (#271), `done_when` checks, and timetable runs as printed crontab, launchd and systemd recipes (`busfactory timetable print`).
* Evidence traces: a supervisor for external CLIs and an append-only trace, with `busfactory runs` to list, inspect, replay and compare them offline (#282, #284, #294).
* Extensions for official CLIs: install, verify and test (`busfactory extensions`). Claude Code and Codex were checked against one version each; the Gemini, Kimi, Copilot, Cursor and Qwen ones are unverified (`docs/COMPATIBILITY.md`). OpenRouter is its own runtime and needs a yes per run, and a driver handoff between providers is shown and answered first.
* Skills the model loads on demand (`busfactory skill`).
* `busfactory sessions`: see and tap into driver sessions open in other terminals (#348). Claude Code can be sent guidance or forked, Codex and the others are watch only at most.
* `busfactory mcp` can drive a live terminal session, one `--allow` per ability (#274).
* depot, a preview: `busfactory depot` queues builds and tests from your worktree on a Docker Swarm of your own, with a TUI screen, MCP tools (`--depot`, plus `--allow depot-control` for cancel and retry) and opt-in routing of a driver's shell commands (`docs/depot/INSTALL.md`).
* The desktop app, an unsigned preview: route designer, live graph, timeline, transcript and metrics, runtime controls, recorded replay and comparison, and diagnostics (`docs/desktop/STATUS.md`). The package carries the same version as the command, and its files say `unsigned-preview`. The app is **busfactory Desktop** (`busfactory-desktop` on Linux, identifier `org.devshell.busfactory.desktop`), whether you install the package or build it yourself.
* A loaded route is drawn in the centre column instead of the lead and its cards (#518): a box per stop with its driver and model, the connections as connections with their conditions and loop counts, fan-out lanes as one box until `Ctrl+O` opens them, and the critical path marked. `/route show <name>` and `route_show_in_session` open it, and so does a route scheduler run you start with `/route`. While a run is live each box shows its state and the attached session it runs on. `PgUp` and `PgDn` scroll, `Esc` or the end of the run brings the usual diagram back.
* The control switches survive a restart (#516): a `[control]` table in the user config (`present`, `attach`, `permission`, `mcp_allow`) is read at start, and `/attach control save` and `/mcp save` write it from the keyboard. A project's settings file cannot set it, a `--control-*` flag still wins over it, and the session log names what it switched on.
* `route_run` over MCP starts scheduler routes, `execution_status` shows their stops and `journey_resume` carries a stopped run on (#480). `route_list` items gain an optional `runner` (`chain` or `route_scheduler`); older clients can ignore it. `--max-parallel N` on `route run`, `route resume` and `run --route` holds a run to at most N stops at once, and `--max-concurrent-executions` now cuts a wider route to what is left instead of refusing it.

### Libraries without a command yet

* Git worktree review, the OTLP exporter and the evaluation runner are in the tree and nothing you can type runs them.

### Security

* On Linux an external CLI runs under a subreaper helper, so what it spawns ends with the attempt.
* The desktop window stays on the app's own pages, and its designer cannot write a shell gate.
* What a route run keeps on disk (its task, each stop's answer, why a stop failed) goes through the redactor. A resumed run reads that copy, so a key typed into a task is not carried over (#462).

### Fixed

* Starting with a model list older than seven days no longer panics (#405).
* The desktop app no longer replaces a run you pick while it is still starting with the fixture replay.
* `route validate` no longer says nothing reads a stop's summary when another stop reads it by the stop's `id`, or when a `[[connection]]` puts the reader after it though the file lists it first. With connections, `{{prev.summary}}` now counts for the stop the connection comes from, and the warning names `{{stops.<key>.summary}}` (#514).
* The test targets that were red on main are green again (#508). The route plan goldens and TUI frames still carried hashes and spacing from before the rename (#465), and the command list had `/tool` and `/mcp` on the same position.
* The pop-up over a session log row shows the whole row (#517). It wraps to the screen instead of cutting at 60 characters, and when a row is taller than the screen it says so and the wheel scrolls it. Card and logbook pop-ups wrap the same way.
* `route validate` now warns when stops that look parallel will run one after another: three or more stops under one `parent` in a file without `[[connection]]`, or `max_parallel` above 1 on a route that is a single line (#515). `parent` only records who launched a stop.
* The lock files move to serde 1.0.230, because 1.0.229 was yanked (#525).
* The command archives for all six targets and the macOS desktop archive now carry `THIRD-PARTY-NOTICES.txt`, and the `busfactory-gui` formula installs it (#525).

### Not verified

* **Live vendor CLIs.** Everything with Claude Code, Codex, Gemini and the others ran on recordings and stand-ins in this round: no signed-in route stop, no three provider demo, no Codex steer, no real agent client against `busfactory mcp --depot`.
* **depot on real machines.** Lab only: two buses in containers on one host. Docker Engine 29.10.1 on x86_64 is the one version tried; an engine below 29 cannot be a worker.
* **macOS desktop.** The check in `docs/desktop/VERIFY-MACOS.md` was waived on 2026-12-08 and **not run**. The app has never been opened on a Mac, and WKWebView behaviour and timings are not verified. The release still publishes a macOS desktop build for Apple silicon, made on GitHub's macOS runner: `busfactory-desktop-aarch64-apple-darwin.tar.gz` (the `busfactory` command and `busfactory-desktop`, unsigned and not notarised, no `.app` or `.dmg`, with `THIRD-PARTY-NOTICES.txt` for both) and the `busfactory-gui` Homebrew formula that installs it. Nobody has run either of them, so treat them as untried.
* **Desktop.** The Linux `.deb` is for Ubuntu 22.04, 24.04 and Debian 12 on x86_64, install tested under a virtual X server only. The macOS files are the untried ones above. No AppImage. No Windows.
* **Builds.** Windows, Linux aarch64 and macOS x86_64 binaries are built and nobody has smoke run them. On Windows the live session tools of `busfactory mcp`, and `busfactory sessions` (with `/sessions` and `/tap`) are refused, and the control switches (`--control-*`, `[control]`) are warned about at startup and then ignored: they rest on Unix sockets and file ownership.

## [0.2.1] - 2026-11-13

A maintenance release: `busfactory mcp` handles a run's output and input more carefully, and the release gate and attestation scripts are harder to steer. Nothing in the `busfactory` command line or the config format changes.

### Security

* `busfactory mcp` no longer puts a run's input on the child's command line (#246). A run is started as `busfactory run --route <name> -- -` and the input is written to the child's stdin, so `ps` cannot show it to other local users. Every trailing newline and carriage return of the input is dropped, as for any stdin prompt. A 200 KB input that used to fail to start on Linux (`Argument list too long`) now runs.
* `busfactory mcp` stores a run's output raw and redacts it when it is read (#247). Before, the failure message (300 bytes) and the tail (4 KiB) were cut first and redacted second, so a key near a cut, or a key sent in pieces over several stream events, left a fragment no pattern recognises. Now the fields of an attempt, the run id and the session are redacted whole before they are stored, the tail and the log keep a raw margin (about 28 to 36 KiB more than is shown), and the whole buffer is redacted before the cut. `docs/MCP.md` says what this covers and lists the residuals (for example a stderr line between two pieces of a key).
* The release export ignores replace refs (#250). Every git call in `export_tree`, `tree_hash` and `declared_version` runs with `GIT_NO_REPLACE_OBJECTS=1` and `GIT_NO_LAZY_FETCH=1`, so a local replace ref can no longer make the attestation hash one tree while the exported bytes come from another, and a missing object fails instead of being fetched. `verify.sh` reads the attestation, signature and public key the same way (#260).
* A symlink blob over 4096 bytes is refused from its `cat-file` header, before its body is read (#250).
* Every `mktemp` in the release gate scripts and hooks is `/usr/bin/mktemp` (#251), so a `mktemp` earlier on `PATH` cannot pick what an exit trap deletes. Both test runners put a spy `mktemp` first on `PATH` and fail if a gate script reaches it. The runners make their own temp dir with `/usr/bin/mktemp` too (#260).
* The skip reason rule is the one the causl gates use, in the push hook, the merge hook and `gate_skipped` (#234): it drops a wider set of invisible characters and counts only non-blank code points, so padding a reason with spaces, combining marks or invisible characters no longer gets a skip through. The docs say plainly that it is a speed bump.

### Fixed

* When the real signature in `attest.sh` fails (for example the key left ssh-agent mid-run), the message keeps ssh-keygen's own reason, minus any line that mentions a passphrase (#260). The key-drop message no longer repeats ssh-keygen's passphrase text, which read like a prompt (#252).
* `release.sh` and `attest.sh` sign a scratch file first and stop with `load it with ssh-add <key> first` when the key cannot sign, a failed attestation leaves nothing behind, a failure or signal during the install undoes only the files whose rename had started (so `--replace` keeps the committed pair as it was), and both scripts clean up and then exit by the signal (#236). `attest.sh` now needs perl.

### Changed

* `export_tree` reads blobs through `git cat-file --batch` in batches of 500 (#237): this repo's 1500 files copy in about 0.8 s instead of 11.7 s, and a release does the copy twice. The checks on each path, on the reply header and on the size are unchanged.

### Tests and docs

* `tests/lib/pty.sh` is a portable pty helper (`pty_run`) that picks the `script` syntax from `uname`, so the ten terminal tests of the release suites pass on Linux and not only on macOS (#258).
* The readiness check of the fake `gcloud` and `busfactory` scripts in the test helpers no longer races with the fork of a freshly written file (the ETXTBSY flake, #232), and the busfactory-mcp fakes keep a planted key out of their recorded argv (#241). The release test runners no longer depend on the caller's gate variables or leave files in `/var/folders` (#235).
* `docs/RELEASE.md`, `docs/TESTING.md` and `docs/MCP.md` describe the above, including the `release-e2e-log.*` files a red e2e run keeps in `TMPDIR`.

## [0.2.0] - 2026-11-12

### Fixed

* `busfactory account add` and `account test` no longer panic with "IO is disabled" (#181). The runtimes that run provider calls (account verify, the OAuth refresh, the background model refresh, and the one `busfactory run`, `run --route` and the TUI share) were built with `enable_time()` only; they use `enable_all()` now, and a test fails if a production runtime is built without IO.

### Added

* New end-to-end tests drive the real `busfactory mcp` for the write round trip, the run round trip, a planted-key check and the flags-off tripwires (#183).
* docs/MCP.md, the README and `busfactory mcp --help` describe `--confirm elicit|never`, the confirmation through elicitation and MRTR, loopback HTTP and the permission-relay no-go (#182).
* `busfactory mcp`: an MCP server over stdio, in a new `busfactory-mcp` crate on `rmcp` 3.9 (D-13). It answers `2026-07-28` (`server/discover`) and `2025-11-25` (`initialize`) as `busfactory` plus the crate version, starts read-only, and lists the read tools below. `--allow write|gates|run` and `--allow-tool` are parsed (`gates` needs `write`, exit 2 otherwise; the run budget flags are refused as not available yet). Every call leaves one redacted line in `~/.local/state/busfactory/logs/mcp/<ulid>.jsonl` (0600), 60 calls a minute are allowed and arguments are capped at 256 KiB. stdout carries JSON-RPC only; the log goes to stderr. `busfactory doctor` lists the audit directory.
* `busfactory mcp` read-only surface (E5, #100): `route_get` (text, SHA-256 revision, parsed stops), `route_explain`, `route_validate` (an existing route or a draft, against the real roster), `route_dry_run` (prompts rendered with an input, gates, resolved drivers, budgets; no model is called) and `driver_list`, all read-only with an `outputSchema`. Resources `busfactory://routes`, `busfactory://routes/{scope}/{name}`, `busfactory://schema/route` and `busfactory://drivers` (an allow-list: anything else is `-32602`), and the prompts `author_route`, `review_route` and `explain_execution`. Text from a file reaches the client wrapped as data and redacted. See `docs/MCP.md`.
* `busfactory route show <name>` prints a route as it will run, and `busfactory route validate [<name>|<path>]` checks files against the format and the driver roster (exit 12 on errors, `--json` for scripts).
* `busfactory mcp --http 127.0.0.1:<port>`: the same server over Streamable HTTP for clients that cannot spawn a process (E11, #106). Loopback only (any other address is exit 2, no override), a bearer token on every request (`BUSFACTORY_MCP_TOKEN`, or 32 random bytes shown once on stderr), 403 for a foreign `Origin` or `Host`, 400 for an unsupported `MCP-Protocol-Version`, and the stdio rate limit and audit log, with the client address on each audit line. `--origin <value>` adds an accepted origin. See `docs/MCP.md` for the SSH tunnel recipe.
* `busfactory mcp --allow write` adds `route_create` and `route_update` (E8, #103): names not paths, validation first, no gate without `--allow gates`, size and stop caps, a credential check, atomic 0600 writes with a `# written through busfactory mcp` first line (`--no-provenance` turns it off), and an update needs the SHA-256 revision it read. 10 writes a minute. `--allow run` adds `route_run`, `execution_status` (with `wait_ms`) and `execution_cancel` (E9, #104): a run is a child `busfactory run` in `dont-ask` with only the `--allow-tool` pre-approvals, capped by `--max-executions` (10), `--max-concurrent-executions` (1) and `--max-cost-usd` (`limits.max_cost_usd`); closing stdin cancels live runs. `BUSFACTORY_MAX_COST_USD` is a new variable that sets `limits.max_cost_usd` for one process. The `explain_execution` prompt works. Details in `docs/MCP.md` and D-15.

* `busfactory mcp --confirm elicit|never` (E12, #107): when the client declared `elicitation`, the server asks the user to retype the route name (and accept a cost under the cap for a run) before `route_create`, `route_update` and `route_run`. `2025-11-25` clients get an `elicitation/create` mid-call; `2026-07-28` clients get `input_required` with an HMAC-sealed `requestState` bound to the call, good once for 10 minutes. `--confirm never` and clients without the capability keep the flags as the only gate. Relaying a run's permission prompts is a recorded no-go (see DECISIONS.md).
* `/route list`, `show <name>`, `save <name> [--user] [--force]` and `run <name> <input>` in the TUI (G7, #126). `list` and `show` open modals (the rows, or the file with the validator's summary under it, `Enter` on a row fills the prompt with `/route run <name> `). `save` takes the latest drafted route, validates it against the real roster, and writes `.busfactory/routes/<name>.toml` (or the user's directory with `--user`, 0600, atomic) starting with `# schema: busfactory://schema/route v1` and `# written through busfactory, <RFC 3339 time>`. The name is checked against `^[a-z0-9][a-z0-9_-]{0,63}$` before the disk is touched, an existing file needs `--force`, and the prompt's `/fix` family now reads the routes on disk. `/route run` is `/route <name> <input>` under a second name, and in a running session it makes the lead call the `route` tool at its next turn.
* `busfactory mcp --allow run` adds the run resources (E10, #105): `busfactory://runs/{run}` is the `execution_status` body without the tail and `busfactory://runs/{run}/log` the run's output, redacted, wrapped as data and cut at the result cap. Only runs the server started are readable; the `explain_execution` prompt points at them.
* A built-in `route-author` driver and `/route new <goal>` (G6, #125). The driver is read-only (`read`, `glob`, `grep` and `mcp:busfactory:*`) and talks to this program's own `busfactory mcp` over stdio, which the binary adds as `[mcp.busfactory]` when you have none (no `--allow`, so no write or run tool exists for it; only the author is offered those tools). `/route new` makes the lead delegate the goal to it in the foreground, so the report comes back as data and the card shows the author like any driver. Its last fenced `toml` block that validates against your drivers is kept as the draft `/route save` writes. It has a cost cap of a quarter of `limits.max_cost_usd` unless its definition names one, and `busfactory doctor` has a `route author` row. See `docs/MCP.md`.

### Commands in the session

* One registry declares every command (G1, #120): the slash line, the palette, the card menu, the completion popup and the help text read the same table, and `@target` (`@lead`, `@instructor`, `@navigator`, a driver name, a run id prefix) is parsed in one place. The README and `docs/spec/05-ui.md` carry that table, generated from it (G10, #129).
* Fixed: `/model` and `/instructor` did nothing. The line was sent to the lead as words, or dropped. They are `Command::SetModel` now, for the lead, a seat (`@instructor`, `@navigator`, or `/instructor` and `/navigator`) or one run (`/model @grep haiku`), and the change takes effect from the next request and lasts for the session (G2, #121).
* Per-driver commands (G5, #124): `/status`, `/cost`, `/log`, `/cancel` (asks first on the lead), `/retry`, `/message`, `/resume` and `/background`, with `i` and `$` on a card and `Status` and `Cost` in its menu. A command on a run in the wrong state is a notice naming the state.
* Security tests for the commands (G9, #128): a slash line in a hook's output, a model's or tool's result, a message or a resumed run never runs as a command; no key from `/login` reaches a file, a frame or a notice; the route author's child never gets `gates` or `run` and starts from the scrubbed environment; every write tool of `busfactory mcp --allow write` asks every time. A new `commands_send` fuzz target covers `send()` and is seeded with every documented command.

### Accounts and models in the terminal

* `/model` with no reference opens a picker of what the connected accounts serve, with context window, prices (`n/a` when the table has none) and capabilities; it filters by the target's role and sets the lead, a run or a seat (G3, #122).
* `/login [provider]`, `/logout <account>` and `/accounts`: pick a provider, name the account, type the key into a masked field (a `Secret` from the first keystroke). The verify runs off the UI loop, and the new account is usable at once for a session that started with accounts (G4, #123).

* `/login openrouter` offers the browser login in a modal: the address and the device code the flow prints, `o` to open the browser, `Esc` to cancel the flow. A session that started with no account now runs on the account `/login` adds, with no restart; the fake key and the fake's default model never go to the new account (G4b, #161).
* `/route new --write <goal>` and `/route edit <name> <change>` let the author save (G8, #127), per command and never as a standing setting. They start a second `busfactory mcp --allow write` child (never `gates`, never `run`) for that one author run, registered as `busfactory-write`; without the flag no write tool exists for the author. Every `route_create` and `route_update` asks in the permission modal with a summary line (`create review (project), 4 stops, no gate`, `update review, revision ab12cd34...`), a pre-approved pattern does not skip it, and "always" is not offered. `edit` reads the file with `route_get` and updates with that revision, so a file changed meanwhile is a conflict. The log gets `route <name> written by route-author`.

### Providers

* Account fallback (F9, #117): `[[account]] fallback = ["b", "c"]` and `[defaults] fallback_on = ["quota", "auth", "overloaded"]` move a run to the next account when the first fails before its first token, with the model resolved again there, a fresh retry budget per account and the conversation unchanged. The header shows `↷ account`, the transcript keeps a `switch` line, and a driver definition can say `fallback: []` to stay put. An account that triggered a switch sits out of selection for a while (30 minutes or the reset the headers named after a quota, 60 seconds after an overload, until `busfactory account test` after an auth failure), in memory only. The instructor and navigator seats fall back the same way. Off unless configured.
* Gemini has a native adapter, `busfactory-provider-gemini`, behind a new `gemini` preset (`api = "gemini-generate-content"`, key in `x-goog-api-key`, `GEMINI_API_KEY`). It keeps thought signatures across tool turns, streams thought summaries, reports reasoning and cached tokens, counts tokens through `countTokens`, and has a priced model table. `gemini-openai` (the OpenAI shim) is unchanged. See `docs/PROVIDERS.md` and D-14.
* `ContentBlock::ToolUse` has an optional `signature`; the other providers leave it empty.
* Claude on Bedrock and Vertex can be chosen from the config file (F5, #113). Two more `api` values of the Anthropic adapter, `anthropic-bedrock` and `anthropic-vertex`, behind the `bedrock` and `vertex` presets. An account says `auth = { sigv4 = true }`, `{ aws_env = true }` or `{ aws_profile = "name" }` for Bedrock and `{ gcloud = true }` for Vertex, with `region` (and `project` for Vertex) on the account or the `[[provider]]`; the wrong auth for an api is a config error with the line. `aws_env` reads the usual `AWS_*` variables at request time, `aws_profile` reads static keys from a `0600` `~/.aws/credentials`, and a Bedrock API key (`AWS_BEARER_TOKEN_BEDROCK`) goes through `env`. The Vertex token comes from `GOOGLE_OAUTH_ACCESS_TOKEN` or `gcloud auth print-access-token` (argv only, 10 s timeout, cached 50 minutes in the credential store). `busfactory account test` makes one real request on the smallest model and shows what it cost, and `busfactory doctor` shows the region and project. A model row can say `price_of`, so a Bedrock inference profile costs what the plain Claude model does.

### Models

* The built-in model tables moved from the provider crates to `catalog/<provider>.json`, and every priced row now writes all four buckets (`null` for none). Nothing about `models()` or `price()` changes.
* `catalog-sync` (in `busfactory-testkit`) refreshes the catalog from a saved models.dev snapshot as a reviewable diff. It never fetches and never writes without `--write`. It writes busfactory's own capability names (models.dev's `tool_call` is `capabilities.tools`, an `image` input is `capabilities.images`, `reasoning` is the row's `reasoning`), keeps capabilities set by hand, and drops the models.dev-named keys an earlier run wrote.
* A model row can carry `price_from`, so an announced price sits beside the current one and starts on its date.
* For OpenRouter the response's `usage.cost` replaces the estimate, and `Usage.cost_source` says which one it was.

### Providers, docs and doctor (F10, #118)

* The providers epic in one place: a provider is a definition (a preset or a `[[provider]]`) that names a wire protocol, models carry their own capabilities, there are adapters for Gemini and for Claude on Bedrock and Vertex, OAuth works where a vendor publishes a login for third-party applications, the model tables live in `catalog/`, and accounts can fall back to one another. What 0.1.0 listed as in the code but not usable (the OAuth method and the Bedrock and Vertex transports) is covered by tests now: the Bedrock and Vertex adapters run through the conformance suite against fake servers, the native Gemini adapter has tests against fakes, and the OAuth flows run against a fake authorization server. None of it has had a live run.
* `docs/PROVIDERS.md` is rewritten around account, provider definition, api and auth, with a page per api. `docs/CAPABILITIES.md` is new and generated (one row per preset, 24 of them) by a test that also fails when the committed page is out of date. `docs/MIGRATION.md` covers a 0.1.0 config: it loads unchanged, and three cases change shape. `docs/SECURITY.md` has rows for a hostile `[[provider]]` and for the OAuth callback, and notes on the `gcloud` subprocess and on the catalog never being fetched at run time.
* `busfactory doctor` prints a row per provider (wire, URL, preset or custom, auth, catalog rows, cache age) and warns about a `[[provider]]` no enabled account uses.
* Loading a config warns, with the file and line, about a `base_url` that is plain `http://` to an address that is neither loopback nor a private network.

### Build

* The TUI is on ratatui 0.30 and crossterm 0.29, and `deny.toml` has no ignored advisories any more: `paste` (RUSTSEC-2024-0436) left the tree with ratatui 0.29. `crossterm` joins `ratatui` in the one-version-only ban list.
* The dashboard's centre column (lead box, junction layer, connectors, cards, return box) is drawn with rataflow 0.1 now. It is a plain dependency of `busfactory-tui` and adds one crate to the lock (+0.6 % binary size). The hand-drawn connectors are gone, and so is the `flow-diagram` feature, so a build from source has no way to turn rataflow off. See `docs/spikes/D1.1-rataflow.md`.
* The frames are the ones the hand-drawn path drew, cell for cell: the same boxes, the same dotted connectors with their travelling dots and pulsing arrow head, the same card hit rects. The 100 frames of the README demo were byte-identical between the two paths when the hand-drawn one was removed.
* With more than three cards the row pans: a drag from empty space in the centre column moves it a card at a time, Shift plus the wheel still does, and the row stops at the first and the last card. The cards beside the window are on the canvas too (their edge and connector show) and come in as it pans.

### Known issues

* These manual checks from `docs/RELEASE.md` were not run for 0.2.0: the keychain on each OS, the terminal emulators (iTerm2, Terminal.app, kitty, WezTerm, Windows Terminal), the Windows build on a Windows machine, a live run against Gemini, Bedrock and Vertex, and the OpenRouter login against openrouter.ai from a release build. Bedrock and Vertex are covered by the conformance suite against fake servers only, and Gemini by adapter tests against fakes.
* The `?` screen shows the key map and not the commands; type `/` for the list, or read the table in the README. Drawing the commands there needs a second page, which changes every help snapshot (see G10 in `docs/DECISIONS.md`).
* `/logout <text>` repeats the text in its notice when no account has that name, and the prompt history keeps the line. `/login` has no such echo.

## [0.1.0] - 2026-11-09

First release. What is in it:

* The `busfactory` binary: a ratatui dashboard (instructor rail, lead session, junction layer, driver cards,
  session log, status bar) and a headless `busfactory run`.
* A lead driver that delegates to sub-drivers defined as Markdown files with YAML frontmatter, an
  instructor that speaks at checkpoints, a navigator for small decisions, and logbooks, transfers and
  memory that carry state from one session to the next.
* The whole application state as one Causl graph, with the commit log as the audit trail and
  snapshots as the session save.
* Anthropic and OpenAI-compatible (OpenAI, Kimi/Moonshot) providers, several accounts per
  provider, credentials in the OS keychain. The OAuth method and the Bedrock and Vertex
  transports are in the code but not usable yet (see Known issues).
* `busfactory version` prints the release tag and commit, `busfactory doctor` checks the setup.
* Release builds for aarch64 and x86_64 macOS, x86_64 and aarch64 Linux (glibc), x86_64 Linux
  (musl) and x86_64 Windows, with a CycloneDX SBOM, `SHA256SUMS` and keyless cosign signatures.

### Known issues

Not proven yet: no real provider has been exercised against a live account by the release
pipeline, and the Windows build has not been run on a Windows machine. `docs/RELEASE.md` lists
the manual checks.

### Build

* MSRV is Rust 1.89 (`rust-toolchain.toml`), up from 1.85, because `rusqlite` 0.41 needs it. I moved to 0.41 for the bundled SQLite 3.54 (RUSTSEC-2026-0459).
