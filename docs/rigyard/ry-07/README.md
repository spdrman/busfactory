# RY-07: Wave Factory admission through the Rigyard ledger

Builds on #892, so it merges together with #892, #891 (ledger), #887 (journal) and #881 (the patch). Ref #859.

I replaced the waiting part of Wave Factory's local queue with the Rigyard ledger, behind an opt-in switch that is off by default. Wave Factory still starts, signs and supervises every program itself (exit codes, signals, test records), and its native queue still runs after the ledger has granted, so memory reserve and slice protection stay Wave Factory's own. The ledger decides who may start next; nothing else changes.

Evidence kinds follow the EPIC: INSPECTED (source at a pin), TESTED (command plus depot passenger id), PROPOSED, UNKNOWN. No benchmark and no timed measurement was run; every number here is a count, an order or a state.

## Pins and what I borrowed

- Wave Factory 709816c7d34da9d44b962ac74896719bfb0a7aa1, cloned inside the passenger from upstream and checked clean at that commit. Nothing was written or pushed upstream.
- `crates/busfactory-rigyard-wf/patch/wave-factory-admit.patch` is a byte copy of the RY-02 patch (#881, branch ry-02-wf-admission-trace at 5a76ff02, sha256 88fdd02c1cc447b7b9df1a3028b7bc25ce3a3249b0892cfc155b4b15cc88889b). It is borrowed, not mine. It is the only borrowed file in the diff; the ledger (#891), journal (#887) and launcher (#892) crates come from the base branch.
- The depot passenger is aarch64 Linux, uid 10001, no systemd, cgroup v2 mounted read-only. Wave Factory builds there with toolchain 1.99.1 (it needs 1.94 or later; the repo pins 1.89).

## The seam

`WAVE_FACTORY_ADMIT` is the one hook the RY-02 patch adds. It names `rigyard-wf-admit`, which opens one ledger ticket per program (one slot, no memory, no CPU), prints `note ...` while it waits and `granted` when it may start, and releases when its stdin closes. `rigyard-wf enable` writes the variable into the project's `.claude/settings.local.json`; `disable` takes it out again.

- Limits come from `machine.toml` and are re-read about every two seconds while a ticket waits, so a live edit of `slots` lets a waiting command in without anybody leaving.
- `slots = 0` means one slot per core, as natively. `memory_gb` and `reserve_gb` are only compared, not enforced, by the adapter: native Wave Factory keeps enforcing them.
- A project that is not switched on is granted at once and never touches the ledger. If the ledger cannot be used, the adapter says so in one note and grants, so the command runs on native admission (still protected natively).
- A holder registry (`holders/<job>-<attempt>.json`, pid plus start time) lets any later admission process sweep a holder that was killed for good: a queued ticket is cancelled, an admitted one released.
- Switch on and off is reversible: if the settings file is still exactly what I wrote, the saved copy is put back byte for byte; otherwise only my inserted fragment is removed, or the call refuses and says to do it by hand. It refuses symlinks and projects that are not protected in `machine.toml`. `enable` also refuses when the installed binary is not the patched one (an unpatched binary would silently stay native).
- `rigyard-wf install` builds the patched binary from a clean git checkout at the pin only, renames the old binary to `<bin>.unpatched` and records both shas. `uninstall` refuses while any project is switched on.

## Acceptance

Rungs: A = no Wave Factory binary (admit process, switch, settings, installer refusals); B = the real patched and unpatched binaries built in the passenger, driven by `tests/wf_859.rs`; U = Wave Factory's own upstream tests.

| # | Line | Result | What ran |
|---|------|--------|----------|
| 1 | Opt-in on: unchanged prompt and command go through admission on both projects; off: native; reversible with no residue | UNPROVEN as a whole. PASS at rung B for the command path | Two projects with lanes ran `cargo build` and `cargo test` and shell lines through the hook (14 admissions in the parity run, 20 in the two-project run, none left held), then switched back with no residue (switch_859, byte-exact restore). A live agent session (D8) and lanes picking up the new settings were not run |
| 2 | `slots`, `memory_gb`, `reserve_gb` keep their meaning, zero included; live edit takes effect | PASS for slots and for the printed numbers. A live edit is shown for `slots` only, so a live edit of `memory_gb` and `reserve_gb` is UNPROVEN; their enforcement stays native | Rung B: three configs (3/7/1, 0/0, 0/0/0) print the same limit, slots and reserve in `machine` and in `rigyard-wf status`; live raise and lower of slots with a waiting command, with the real binary and with the admit process alone |
| 3 | Exit codes, signals, stdout, stderr match native except documented extra lines | PASS | Rung B: 26 recordings equal between native and hook set, with 2 documented extra stderr lines (`factory: rigyard: waiting for a slot, ...`), including an abort (SIGABRT) and a TERM while waiting |
| 4 | A command waiting for Rigyard holds no native slot | PASS | Rung B: slot directory while waiting: native waiter leaves `wait-N.lock`, a waiter behind Rigyard leaves none and the held count stays 1 |
| 5 | Memory protection holds in the same cgroup tree | UNPROVEN | The passenger has no writable cgroup v2 subtree and no systemd (#882). The test prints `UNPROVEN` and fails only when `RIGYARD_REQUIRE_HARD` is set. The patch does not touch the slice code (INSPECTED), which is not a run |
| 6 | Patch applies at 709816c; installer refuses another commit; hook unset gives identical results | PASS | Rung B: numstat is 2 files, +58 -4; installer refuses another commit and a dirty tree; with the hook unset 26 recordings are equal in code, stdout, stderr and slot directory listing. One file, `standstill.json`, is left out of the listing comparison (see gaps) |

Rung U: Wave Factory's `machine::` tests give 77 passed and 2 failed on the native tree and the same 77 and 2 on the patched tree. The two failures are the passenger: no clippy and rustfmt components, no `busctl`.

Counts, rung A and B together: 56 tests, all passed in one run (admit 15, install 4, settings 6, switch 12, wf 19).

Depot passengers (project busfactory, cache key ry07):
- probe 01a2c0fd-4b9a-7346-a7b5-62c604e4c233
- red run 01a2c10c-9116-7655-a079-75bef8400c65 (failing on stubs, committed red first: 5e2741bc)
- green run 01a2c132-16b6-731a-8030-4d0e33888855 (56 passed)
- upstream native 01a2c14b-2fe6-779d-b885-b580684a441c, upstream patched 01a2c139-30dc-73e9-a275-6ffcb39d9e59
- first green run 01a2c132-16b6-731a-8030-4d0e33888855 (56 passed, before the one-caller helpers were inlined)
- final run after the inlining, one job (`docs/rigyard/ry-07/run-gates.sh all`) 01a2c161-af87-754f-9c79-746632c1c433: `cargo +1.99.1 fmt --check` clean, `cargo +1.99.1 clippy --no-deps --all-targets -- -D warnings` clean, and the 56 tests again, rung A and B (admit 15, install 4, settings 6, switch 12, wf 19), all passed
- lint-only runs that led to it: 01a2c15b-2d7e-7716-8a9f-22fc27b5f717 (all 56 passed; clippy stopped on `busfactory-rigyard-journal` from #887, `journal.rs:85` type_complexity, which is not in this diff; I switched to `--no-deps`), 01a2c15c-cf9c-7539-86c9-fed20b48ff8d and 01a2c15f-2233-7556-a056-1711fd29efa1 (two small findings in my crate, fixed: `sort_by_key` in `holders.rs`, a single-element loop in `tests/wf_859.rs`)

Logs are under `evidence/`.

## Gaps I found (named, not hidden)

- The fail-open path (`become_program`, when the native runtime folder is unusable) execs the program and the lease closes at exec, so the reservation is released while the program still runs. A test records it as a GAP (the ledger shows no holder while the program runs).
- Paths the patch cannot cover: non-cargo gate steps, compilers not called through the wrapper, build scripts, git hooks. Native standstill escape is not replaced.
- Fairness order differs from native FIFO: the ledger takes the least-used project first. Order within one project and agent is FIFO (tested).
- The RY-06 launcher is not on this path: Wave Factory starts its programs itself so exit, signal and test records stay native. Launcher bounds (hard limits) therefore do not apply to Wave Factory programs: UNPROVEN here. An exec-protocol patch v2 that hands the child to the launcher is PROPOSED only.
- Running sessions keep the environment they started with, so switching on or off applies to sessions started afterwards.
- `standstill.json` is written by the native queue when a slot is still held by the previous command at the moment the next asks. It showed in one native run and not in the next, so I leave it out of the listing comparison. Another hook-set difference, `later-admission` (the note file for the extra line), is also left out and counted as the documented extra.

## Rollback

`rigyard-wf disable --all` restores each project's settings from the saved copy (or removes my fragment), then `rigyard-wf uninstall` puts the unpatched binary back and checks shas. Unsetting `WAVE_FACTORY_ADMIT` alone already gives native behaviour.

## WRAPPER-CHECK

- `Setup`: grouping (paths, limits and ids that vary together) and conversion from env.
- `Holder`, `Enabled`, `Record`, `Machine`, `Protected`, `Effective`: grouping or conversion of on-disk JSON and TOML.
- `holders::{dir,write,remove,list,start_time}`, `switch::{enabled,is_on,enable,disable}`, `install::{install,uninstall,record,sha256_file,prepare}`, `machine::{parse,load,in_force,effective,shown,total_memory,cores}`, `paths::{state_dir,machine_toml,write_atomic}`: two or more callers (library, CLI, tests).
- `admit::run` (contract: the hook protocol), `ledger_file`, `now`, `say`, `refresh`, `patiently`: two or more callers.
- Inlined into their one caller (behaviour kept, same 56 tests green): `admit::{hold,queue,sweep,host_id,is_busy}` into `run`, `patiently` and `refresh`; `install::check_compiler` into `install`; `machine::Machine::check` into `Machine::parse` (its one caller); `switch::{env_open,fresh}` into `insert` and `enable`; `paths::{home,config_home}` into `xdg` and `machine_toml`. The one-use consts moved into their fns too (`POLL`, `HOLD_POLL`, `REFRESH`, `PROBE_AGE`, `HOST`, `BUSY_TRIES`, `BUSY_PAUSE`, `OLDEST_RUSTC`, `SHARE`, `RESERVE`, and `SETTINGS` written out).
- Still free items: `PIN`, `PATCH`, `GB`, `MOST_SLOTS`, `KEY`, `BY_HAND`, `MARK` have two or more uses or are used by the CLI and tests; `limit_of` and `reserve_of` in `machine.rs` have two callers each (`Machine::parse` and `effective`), so they stay under reuse.
- Test only items sit in `tests/`.

## What needs a person or a host

- A passenger with a writable cgroup v2 subtree (#882) for line 5.
- A real agent session with the switch on, to close the D8 part of line 1.
- Anything timed (queue wait or admit latency) waits for the final phase and a MERCURY turn through `bench-queue.sh`; I wrote no benchmark.

No UI exists in this change, so no contrast figures apply.

## Review, 2026-12-29

- The installer test cloned the pinned source with hard links and died in one passenger with "Invalid cross-device link" (job 01a2c188-66a3-711a-b8f2-93548daad239 in #898). It clones with `--no-hardlinks` now, so line 6 no longer depends on where the temp folder sits.
- With #887 fixed, clippy -D warnings runs without `--no-deps` on the whole stack; the review run is job 01a2c1ea-a265-766a-bdfa-76eeb2e68ff0, the tests of every Rigyard crate are job 01a2c1ea-a4f8-71b1-86f6-5debe54d8808.
- The fail-open gap stays a named gap, decided in the review: a program that falls back to native after admission loses its reservation at exec. The fix is patch v2 (keep the lease across the exec, or run the program as a child while the lease is held), and it needs a rebuild of the patched binary and a new line 6 run, so it is PROPOSED here and not done.
