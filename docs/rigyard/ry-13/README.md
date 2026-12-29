# RY-13: CLI, MCP server, status screen and opt-in routing

Pins: Depot main `a773aaf17ece85e9f49323e526e1b73f50576d1f`. Stacked on RY-06 (#892, branch `ry-06-bounded-local-exec`), which sits on RY-05 (#891) and RY-04 (#887). Evidence kinds follow the EPIC: INSPECTED, TESTED (command and depot job id), PROPOSED, UNKNOWN. Everything here is a count, an order or a state. Nothing was timed, nothing ran on MERCURY, nothing needed a model key.

## What is in the PR

| What | Where |
|---|---|
| New crate, library `busfactory_rigyard_cli` and binary `rigyard` | `crates/busfactory-rigyard-cli/` |
| Old Depot command and tool to Rigyard map (75 rows) | [depot-map.csv](depot-map.csv) |
| The 14 exit codes of Rigyard's own range (220 to 233) | [exit-codes.csv](exit-codes.csv) |
| The two scripted session protocol files and what the server answered | [protocol/](protocol/), [session-transcript-claude-code.txt](session-transcript-claude-code.txt), [session-transcript-codex.txt](session-transcript-codex.txt) |
| Before, installed and restored hashes of the files the routing touches | [config-hashes.txt](config-hashes.txt) |
| TUI snapshots at 80x24 and 120x40 | [snapshots/](snapshots/) |
| Depot logs: red, a failing run, a failing run with the workspace guard, an amd64 run, the final green run | [evidence/](evidence/) |

Files I borrowed from other PRs (one small edit each, each with a red test or a failing run before it):

* `crates/busfactory-rigyard-journal/src/journal.rs` (RY-04): `Journal::jobs()` (newest first, there was no way to list jobs) and an `Immediate` transaction with a re-read of the version when a fresh journal is created, plus a retry while SQLite is busy switching to WAL. Tests: `tests/jobs_865.rs` and `tests/open_race_865.rs` in that crate.
* `crates/busfactory-rigyard-launch/src/supervise.rs` (RY-06): the `rigyard-launch: protection: ...` stderr line is skipped when `RIGYARD_LAUNCH_QUIET` is set (the driver sets it, and the launcher removes it from the command's environment), so a wrapped command's stderr is the command's own.
* `crates/busfactory-testkit/tests/workspace.rs`: `every_crate_forbids_unsafe_code` demanded exactly one root file per crate. A crate with a lib and a binary (RY-06 and this one) fails it, so it now asks for at least one and still checks every root file it finds.

## Acceptance

| # | Line from #865 | Result | Evidence |
|---|---|---|---|
| 1 | Scripted Claude Code style and Codex style sessions submit, inspect and cancel work through the MCP server and the CLI, following a recorded protocol file | PASS for the scripted part. UNPROVEN in a real session (stays in gate L) | TESTED: `mcp_865` (13 tests) in depot job `01a2c15a-7cb6-75e2-959c-e0ff186463b9`, protocol files in [protocol/](protocol/), transcripts above. The two protocol files are hand written from the MCP stdio transport as I read it, they are not captured from a real host |
| 2 | Wrapped output, signals and exit codes match the direct run, queue reasons appear while waiting | UNPROVEN as written: a command that traps TERM and exits 0 gives 0 run directly and 143 wrapped (below). Every other case matches | TESTED: `output_and_exit_code_of_a_run_are_the_commands_own_865`, `a_command_ended_by_a_signal_exits_128_plus_the_signal_865`, `routed_commands_pass_output_and_exit_codes_through_865` (six commands, stdout, stderr and code compared byte for byte with the direct run), `a_job_waits_with_a_reason_that_is_printed_and_listed_865`, `a_routed_command_waits_for_a_slot_and_says_why_on_stderr_865`, `a_signal_to_the_wrapper_reaches_the_command_and_the_exit_code_says_which_865`, same job |
| 3 | The bypass variable runs the command directly. Uninstall restores the prior shell and agent configuration byte for byte | PASS | TESTED: `the_bypass_variable_runs_the_command_directly_and_touches_no_state_865` (no journal file is created), `install_then_uninstall_restores_every_file_byte_for_byte_865` ([config-hashes.txt](config-hashes.txt): the three hashes after uninstall equal the three before, the file that did not exist is gone again), plus the drift cases (`a_shell_file_edited_after_install_loses_only_the_block_865`, `an_agent_settings_file_edited_after_install_is_left_alone_and_reported_865`), same job |
| 4 | TUI snapshots exist and pass at 80x24 and 120x40 | PASS | TESTED: `snapshot_at_80x24_865`, `snapshot_at_120x40_865`, `snapshot_with_the_second_row_selected_865`, `snapshot_of_an_empty_queue_865`, same job. The interactive key loop (`rigyard tui` without `--once`) is UNPROVEN, no terminal in the depot |
| 5 | No new model API key is needed anywhere | PASS | TESTED: `no_model_key_is_read_or_needed_anywhere_865` (every source file is scanned, the command's environment has no key), and the whole suite ran with an empty environment (`env_clear`) apart from PATH, HOME and the `RIGYARD_*` knobs, same job |

Final run: depot job `01a2c15a-7cb6-75e2-959c-e0ff186463b9`, project busfactory, profile unit-test, ran on macbook (arm64). Counts: `rigyard-journal` 1 + 15 + 1 (`jobs_865`, `journal_856`, `open_race_865`), `rigyard-cli` 21 + 3 + 13 + 16 + 10 (`cli_865`, `exit_865`, `mcp_865`, `route_865`, `tui_865`), `busfactory-testkit --test workspace` 17. All passed, 0 failed. The same code before the inlining pass ran on mars (amd64) in job `01a2c137-d89e-734c-bb92-450e382fd545` with the same counts.

Red first: job `01a2c10c-5d51-76e1-a7c1-497f792ac8a0` ran the tests against a stub crate: 61 failed (1 `jobs_865`, 21 `cli_865`, 1 `exit_865`, 12 `mcp_865`, 16 `route_865`, 10 `tui_865`) and 3 passed (they only read the committed CSV files). The red tests were committed before any code. The race in opening a journal has its own red job `01a2c127-d6db-72d1-989d-fe8e29b12ade` (`table schema_meta already exists`), committed red before its fix.

Runs that failed on the way, kept as evidence: `01a2c125-21b8-752b-82a9-6e49a947a211` (first run with code: the journal race, plus four route tests that failed because my fake `cargo` script looked at `$1` when it had to look at `$2`, plus the four snapshot tests that had no snapshot files yet), `01a2c130-b3a4-7070-b06d-6740f9743eb8` (the race again under load, and the workspace guard).

### The difference in act 2

If a signal reaches the wrapper, the wrapper passes it on, the launcher ends the command and reports it as ended by that signal, so the exit code is 128 plus the signal even when the command traps it and exits 0 itself. A command that dies of a signal on its own gives the same code as the direct run (137 for `kill -9`). A command that is stopped by the wrapper gives 143 for TERM where a direct run, if it trapped TERM and exited 0, would give 0. The test asserts 143 and that the command saw the signal.

## How it works

* No daemon. `submit` writes the job into the journal, probes this machine, puts a ticket in the ledger, and starts a detached `rigyard drive JOB` (`--no-driver` skips that, then you run `rigyard drive JOB` yourself; another driver's admission pass can admit that ticket first, in which case it holds its slot until its own `drive` runs). `run` does the same and drives in the foreground. A driver admits through the ledger, records the intent, starts `rigyard-launch` in its own process group, records the launch, copies stdout and stderr to its own (and to a log file in the state directory) when they are not a terminal, forwards TERM, INT and HUP, and closes the attempt with evidence built from the launcher's report.
* State lives in `RIGYARD_HOME`, else `$XDG_STATE_HOME/rigyard`, else `~/.local/state/rigyard`: `journal.sqlite`, `ledger.sqlite`, `logs/`, `runs/`, `route/`.
* A refusal (no host can ever run it) is recorded as an attempt on target `unplaced`, closed `rejected` with error code `unschedulable`, and shows as state `refused`. A job cancelled while queued has no attempt and shows `cancelled`.
* `retry` always makes a new job (idempotency key `retry:<old id>:<uuid>`). A held (unknown) earlier attempt needs `--acknowledge-unknown`, exit 228 otherwise, and the old attempt stays held.
* Job ids resolve by full id, unique prefix or unique suffix. The screen shows the last 8 characters, because the first characters of a UUIDv7 made in the same minute are the same.
* MCP: newline delimited JSON-RPC 2.0 on stdio, written by hand (no extra dependency): `initialize`, `ping`, `tools/list`, `tools/call`. 13 tools. The 9 read-only ones are always on (`rigyard_audit`, `_doctor`, `_hosts`, `_list`, `_logs`, `_queue`, `_report`, `_status`, `_wait`). `--allow submit` adds `rigyard_submit` and `rigyard_retry`, `--allow control` adds `rigyard_cancel`, `--allow admin` adds `rigyard_tune`. A call to a switched off tool answers with an error that names the flag. `rigyard_passengers` and `rigyard_buses` are accepted as call names for `rigyard_list` and `rigyard_hosts`. A `notifications/cancelled` for an open `rigyard_wait` ends it without an answer. The client name from `initialize` is stored as the job's client.
* Routing: `rigyard route install --shim-dir DIR` writes shims for cargo (build, check, clippy, test, nextest), pnpm and npm (build and test), pytest. Nothing else is touched unless I name it: `--shell-rc FILE` appends a marked PATH block, `--claude-settings FILE` adds a PreToolUse hook. Install records the hash of every file before and after and keeps a copy of each original in the state directory. Uninstall puts the original bytes back. If a shell file changed since, only the marked block is taken out (stderr says so, exit 0). If an agent settings file changed since, it is left alone, exit 229, and `route status` shows it as changed. A second install is refused (229). An Offrig shim already first on PATH for a routed command stops the install (229) and `doctor` names it. `RIGYARD_BYPASS` runs the real command directly and never opens the state. A command that runs inside a job (`RIGYARD_JOB` is set) also runs directly, so a shim inside a build does not wait for the slot its parent holds.
* The hook answers with `permissionDecision: ask` and an `updatedInput` that runs `'<rigyard>' run --client claude-code -- <command>`, only for a plain `cargo`, `pnpm`, `npm` or `pytest` command with none of the shell characters `| & ; < > ` $ ( ) \ " ' * ? { } [ ] ~ # ! =` in it. It never widens a permission.
* `rigyard doctor` checks `state`, `launcher`, `hosts`, `command_word`, `competing_wrappers`, `route`. `command_word` is the RY-16 condition: it walks PATH, and if a `rigyard` that does not answer `rigyard ... (busfactory)` to `--version` comes before this binary, or this binary is not on PATH while another one is, it fails (exit 231) and names the path and what it said. Tested with a stub in front, behind, and alone on PATH.
* The binary is a separate `rigyard`, not `busfactory` with a different `argv[0]`. That differs from the RY-16 open question 4 and is PROPOSED, nothing else depends on it yet.
* `passengers` and `buses` still work on the CLI and print one stderr line (`rigyard: passengers is the old Depot name and will go away; use list`). The full map is [depot-map.csv](depot-map.csv): 14 commands carried, 6 new, 5 deferred, 11 dropped; 12 tools carried, 1 new, 5 deferred, 20 dropped, each with a reason. Of the 21 admin tools moved from #799 I carry audit, report and tune, defer the backup and state moves and the config set, and drop the Swarm-only ones.

## Status screen: contrast

Measured by the test `palette_pairs_meet_wcag_aa_in_both_themes_865` (WCAG relative luminance) and over every drawn cell by `every_drawn_cell_meets_wcag_aa_in_both_themes_and_sizes_865` (every cell has an explicit colour, 514 and 594 text cells dark and light, both sizes). Job `01a2c15a-7cb6-75e2-959c-e0ff186463b9`.

| Pair | Dark | Light | Needed |
|---|---|---|---|
| text on background | 13.36 | 15.80 | 4.5 |
| muted text | 7.01 | 6.39 | 4.5 |
| ok (green) | 10.85 | 5.08 | 4.5 |
| warn (amber) | 9.78 | 5.93 | 4.5 |
| bad (red) | 7.30 | 6.57 | 4.5 |
| selected row | 8.50 | 6.67 | 4.5 |
| border | 4.83 | 4.55 | 3.0 |

Lowest over all drawn cells: 4.83 dark, 4.55 light, at both sizes.

## WRAPPER-CHECK

* Structs: `State` (grouping: dir, journal and ledger go everywhere together), `SubmitSpec` (grouping: eleven fields, built by submit, run, the shim, the MCP tool and retry), `Drive` (grouping: min level and foreground vary together per call), `Tool` (grouping: name, gate, text and fields of one tool), `Server` (grouping), `Check` (contract: the JSON of doctor), `JobView`, `ReservationRow`, `HostRow`, `Counts`, `Overview` (contract: the JSON the CLI and MCP print and the screen draws), `Palette` and `Theme` (contract: the screen API the tests use), `Route`, `Tracked`, `Manifest` (grouping, and the manifest is an on-disk contract), `Fail` (conversion and invariant: carries the exit code, `From` the journal, ledger, io and JSON errors), `ToolError` (conversion: bad arguments become JSON-RPC -32602, a failed tool becomes an error result), and the clap types `Cli`, `Work`, `Submit`, `Command`, `HostsCmd`, `RouteCmd` (contract: the derive needs them).
* Constants: the 14 exit codes and `TABLE` (contract: the table is the documented range, a test compares it with the CSV), `TOOLS` (reuse: list and call), `ROUTES` (reuse: shim, hook, install), `BEGIN` and `END` (reuse: install and uninstall), `GIB` and `VERSIONS` had one use each and now sit inside `route::shim` and the `initialize` arm of `Server::handle`.
* Functions, each with 2 or more callers or a rule: `home`, `tick`, `now_ms`, `fixed_tick` (reuse), `probe_local` (reuse: submit, drive, `hosts probe`), `job_view`, `overview`, `is_over` (reuse), `parse_cpus`, `parse_size`, `parse_priority`, `resolve`, `submit`, `settle_refused`, `cancel`, `retry`, `tune`, `spawn_driver`, `list`, `log_page`, `wait` (reuse: CLI and MCP, or CLI and a driver), `launcher_path` (reuse: driver and doctor), `evidence_of` (conversion: a launcher report becomes journal evidence), `run_foreground` (reuse: run and the shim), `parse_allow` (invariant: only known gates), `text_arg`, `need`, `number_arg`, `answer`, `failure`, `tool_result` (reuse), `matching`, `digest`, `quote`, `is_ours`, `on_path`, `offrig_shims`, `routed_programs`, `manifest_path`, `read_manifest`, `write_file` (reuse), `status` (reuse: CLI and doctor), `contrast`, `rgb`, `fit`, `short`, `draw`, `text`, `render` (reuse, and `contrast` is the tested accessibility measure), `check`, `foreign_found` (reuse), `describe`, `what_it_waits_for`, `host_lines`, `spec_of`, `show`, `started` (reuse).
* Helpers that had one caller (`run_admitted`, `watch_signals`, `poll_every`, `exit_of`, `execute`, `command_word`, `shim_text`, `hook_entry`, `what`, `schema`, `canonical`, `run_tool`, `call`, `flag_arg`, `GATES`) are inlined at their call site.

## Still UNPROVEN or open

* A real Claude Code or Codex session: no outside session in this PR. The protocol files are my reading of the MCP stdio transport, not recordings. The hook output shape is recalled from the documented contract and nothing here checks it against a real client.
* The key loop of `rigyard tui` (q, r, up, down) has no test, there is no terminal in the depot. The drawn frames do.
* A terminal on stdout and stderr: the driver then hands the terminal to the launcher and keeps no log. Untested.
* The command's stdin is closed (the launcher gives it `/dev/null`), so a wrapped command that reads stdin gets nothing.
* Hard cgroup limits: the launcher refuses `--min-level hard` where it cannot give it, and `a_job_that_needs_hard_limits_is_refused_or_runs_hard_never_quietly_reduced_865` accepts either outcome, so this PR does not show which level a depot host gives (RY-06, #882).
* The execution timeout is recorded with the job and is not enforced yet.
* If a driver is killed with SIGKILL, its reservation stays until RY-08 recovers it.
* `--min-level` is not stored in the job, so `retry` takes it again (default reduced).
* Codex settings are TOML and are not edited. Only a Claude style JSON settings file is.
* A retry takes the working directory and environment of the process that retries.
* `RIGYARD_TICK` fixes the logical clock for tests. With it set, `--queue-timeout` is only reached when it is 0.

## Found on the way

### 1. Two processes opening a fresh journal

## What was expected
Two commands started together on a new state directory both open the journal.

## What actually happened
The second failed with `journal: table schema_meta already exists`, because `Journal::open` read the schema version before it held the write lock, and under load with `database is locked` while switching to WAL. The CLI hit it when a driver and a `list` started together. Red job `01a2c127-d6db-72d1-989d-fe8e29b12ade`.

## Proposed solution
Create the schema in an `Immediate` transaction after re-reading the version, and retry the WAL switch while SQLite reports busy. Done in this PR, with `open_race_865`. Green in `01a2c15a-7cb6-75e2-959c-e0ff186463b9`.

## Alternatives
Make every caller retry on open (the same fix in many places), or open the journal once in a daemon (not in this design).

### 2. The workspace guard fails for any crate with a library and a binary

## What was expected
`every_crate_forbids_unsafe_code` checks that each crate forbids unsafe code.

## What actually happened
It also asserted exactly one root file per crate, so RY-06 and this crate (lib.rs and main.rs) make it fail: 28 files for 26 crates, job `01a2c130-b3a4-7070-b06d-6740f9743eb8`.

## Proposed solution
Ask for at least one root file per crate and keep checking every root file found. Done in this PR.

## Alternatives
Leave the test and put the binary under `src/bin/` (it would still not be a root file, so the guard would stop looking at it), or exclude the two crates by name.

## Rollback

Delete the crate and the three small edits listed above. Nothing else reads the state directory, and `rigyard route uninstall` puts every file it touched back.

## What unblocks next

RY-14 (#866) was waiting on this crate.

## Review, 2026-12-29

- The host id fix that #899 found is here now: the CLI reads /etc/machine-id, then /var/lib/dbus/machine-id, then the hostname, and skips an empty file, like the Wave Factory adapter. Red first: job 01a2c1d3-a59a-777c-a4ae-b01129a1f4a5 (the boot id came back instead of the hostname), green in job 01a2c1ea-a4f8-71b1-86f6-5debe54d8808.
- The `RIGYARD_LAUNCH_QUIET` edit to the launcher had no run of the launcher suite after it; job 01a2c1ea-a4f8-71b1-86f6-5debe54d8808 runs that suite on the merged stack.
- The workspace guard comes from #892 now, the same blob dab32f94.
