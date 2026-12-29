# RY-11 evidence

Kinds: INSPECTED (read in source), TESTED (I ran it, job id given), PROPOSED, UNKNOWN. Pins: Depot main a773aaf17ece85e9f49323e526e1b73f50576d1f, Offrig v0.11.3 37fc3e412b4085fe1c1d673aaec9d5f329b06637.

Final run: depot job 01a2c0f9-3a05-728f-8166-3afc5b1f5653, `cargo test --locked -p busfactory-rigyard-offrig --no-fail-fast -- --test-threads=4 --nocapture`, 168 passed, 0 failed (59 are mine, 109 are RY-09's and all still green). Log: evidence/depot-green-nocapture-01a2c0f9-3a05-728f-8166-3afc5b1f5653.log. Red runs before the code: 01a2c0df-da86-757d-bbbe-8cdcc75f31dc (49 of the 55 tests in that log failing on the stub, 6 passing), 01a2c0e6-71b7-772b-b81c-098567ad4c1a (restart and closed list failing), 01a2c0ea-9ded-74b0-8e69-f90f3574edf2 (two replay tests failing). A first implementation run, 01a2c0e2-7e54-73de-b1dc-84ee3b41fa6a, had 5 failing tests that led to the findings below.

## Rungs

- Rung 1, a real client and a real worker on two ends: the depot cannot host it (#879, #882, #874). Nothing here ran at rung 1.
- Rung 2, a real client and a real offrigd through the loopback: the RY-09 guard refuses `_loopback`, so the wrapper is not in that loop. Not used.
- Rung 3, my code against a fake far end (`examples/argv_offrig.rs`): everything below. It proves my code, not Offrig. Two tests replay the real client output that RY-03 recorded (an unknown rig and an unreachable engine), which makes the classification input real while the process is still the fake.

## Acceptance

1. **UNPROVEN overall.** The argv half is TESTED at rung 3: the recorded argv shows `--rig rig-a` once and no other rig (line `ARGV|admitted-run` in the green log), two rig names for one machine share one slot and each job keeps its own rig, the environment names are `DO_NOT_TRACK HOME OFFRIG_NO_TELEMETRY PATH TMPDIR`, stdin is at EOF and the client is its own group leader. The run half on a real worker is UNPROVEN (rung 1).
2. **TESTED at rung 3, UNPROVEN for the real client.** The client here is my own fake binary. With the rig removed (`PROCS|rig-removed`) or down (`PROCS|rig-unreachable`) the job ends Rejected with `config_error` or `daemon_unreachable`, the process sampler saw 0 processes carrying the command, no side effect on the far side and none on the client. The negative control (`PROCS|detector-control`, a rig that runs locally) shows the sampler sees 1 process and the client side effect, so the zero is meaningful. A loss after the start ends Unknown, held, not retried. A real rig removed or unreachable stays UNPROVEN.
3. **TESTED at rung 3, not against a real worker.** Kill after the intent, after the wrapper started, and in the middle of the run, then restart: at most one client start and one far side effect per attempt id. A newer owner generation cannot start the old attempt. Two dispatchers for one attempt start one client. A kill between the journal intent and the handle row is adopted on restart (finding 2).
4. **PASS.** The sha256 is compared before the binary is executed, then `--version` is read with a clean environment and a 5 second limit; a binary with one extra byte, another version and a missing file are each refused by name and never executed, and the wrapper checks again right before the spawn. Residual: a swap between the wrapper check and the exec is narrowed, not closed. The pin values of the real v0.11.3 release binary are UNKNOWN: they come from deployment config, and nobody has recorded them.
5. **PASS.** 18 named reasons from the adapter and the wrapper plus the 18 argv shapes of the guard, 36 rows in rejected-combinations.csv, each with a test. `paths_863` fails when a row has no test, a closed list gains a variant without a row, or a named test does not exist.

## Mutations

Job 01a2c0f2-9311-72a2-b058-8866c03eadfb: 18 of 18 caught. The first run (01a2c0ee-a98a-7404-9ddf-7a0b370806df) caught 16: one filter matched no test (the wrapper pin check) and one mutation needed a test that did not exist yet (a job pinned to another alias of the same host). I fixed both, and the script now reports NO-TEST-RAN when a filter matches nothing.

- M01 CAUGHT failed=2 reservation is not checked against the ledger
- M02 CAUGHT failed=1 a pinned target that differs from the rig is ignored
- M03 CAUGHT failed=1 the rig need not be an alias of the reserved host
- M04 CAUGHT failed=1 a job that allows fallback is dispatched
- M05 CAUGHT failed=1 a credential named variable is forwarded
- M06 CAUGHT failed=1 a working directory may leave the workspace through a link
- M07 CAUGHT failed=1 the adapter does not check the pin
- M08 CAUGHT failed=1 the checksum is not compared
- M09 CAUGHT failed=1 the wrapper does not check the pin again
- M10 CAUGHT failed=1 the wrapper does not compare the rig with the persisted intent
- M11 CAUGHT failed=1 the client inherits the environment of Rigyard
- M12 CAUGHT failed=3 a quarantined or open attempt gives its reservation back
- M13 CAUGHT failed=2 a second dispatcher or an orphan intent is an error, not a resume
- M14 CAUGHT failed=1 the client starts in the directory of the wrapper
- M15 CAUGHT failed=1 telemetry is not switched off
- M16 CAUGHT failed=1 a deadline stop is not read as a stop request
- M17 CAUGHT failed=1 a job may set an OFFRIG_ variable
- M18 CAUGHT failed=1 a secret in the command line is sent
- 18 of 18 caught

## Not done, stated plainly

- No benchmark and no timed line (counts, ordering and states only).
- The adapter has no production caller yet (RY-12, RY-13 and RY-15 wire it).
- The raw event stream of the client is kept in `work/<attempt>/events.ndjson` (mode 0700). Ingesting and redacting it is not part of this change.
- UNKNOWN: whether Offrig maps a client subdirectory to the same remote directory.
- No UI, so no contrast numbers.

## Findings

### The deadline stop was classified as an infrastructure failure
## What was expected
A command stopped because of its deadline, with the client acknowledging the stop with exit 143, ends TimedOut.
## What actually happened
`rigyard-wrap` set `seen.cancel_requested = asked`, so only a user cancel counted. A deadline stop ended InfrastructureFailed. RY-09's one deadline test did not catch it.
## Proposed solution
One line in the wrapper: `seen.cancel_requested = true` once the wrapper itself sent the stop. Done here, covered by `a_command_that_outlives_its_limit_is_stopped_and_ends_timed_out_863` and mutation M16.
## Alternatives
Add a second state for a deadline stop. I did not, the lifecycle already has TimedOut.

### A kill between the journal intent and the handle row strands the job
## What was expected
A restart after any kill during the start either finishes the start or refuses it by name.
## What actually happened
`Store::begin` writes two SQLite files without a shared transaction. A kill between them leaves a journal attempt in phase IntentWritten and no handle row. The journal then refuses a new attempt, and `reconcile_lost` only scans handle rows, so the job is stuck. Two dispatchers racing on a fresh attempt id also made the loser fail.
## Proposed solution
`Store::adopt(attempt_id)` inserts the missing handle row from the journal attempt (only while the phase is IntentWritten, with the current generation) and the adapter calls it when `begin` fails or the attempt is unknown. Covered by the kill test and `two_dispatchers_for_one_attempt_start_one_client_863`, and by mutation M13.
## Alternatives
Make `begin` itself repair the gap, or put both tables into one database. Either changes RY-09's layout, so I left that to its owner.

## WRAPPER-CHECK

- `Unsupported` enum: contract (the closed list the rows and tests are checked against) and conversion (to the reason text in the receipt), 2+ callers (adapter and wrapper).
- `Pin` and `Pin::verify`: grouping (version and sha256 vary together), invariant (nobody executes a binary without it), 2 callers (adapter and wrapper).
- `clean_env`: reuse, 2 callers (the version probe and the wrapper spawn).
- `RigEntry`: grouping (name, enabled, hosted per rig).
- `Error` (dispatch): conversion of store, ledger, journal and OS errors.
- `Dispatched`: grouping (state and the child handle).
- `Adapter`: grouping (store, paths, pin, rigs).
- `Plan` (private): grouping (rig, args, cwd, deadline).
- `check` (private, runs for a fresh start and for a resume): invariant, the ordered refusals before any launch.
- `Adapter::dispatch`, `Adapter::release_when_clear`: the public API; the release is an invariant (never while the store holds the reservation).
- `Store::adopt`: invariant (only an IntentWritten attempt, current generation).
- `refuse` (wrapper): reuse, 2+ callers (guard rejections and strict checks). `Strict`: grouping (rig, pin, cwd).
- Test-only items live under tests/ and examples/ and are not production code.

## After the RY-09 settle order fix (2026-12-29)

`Store::settle` now writes the receipt before it moves the handle (#889, merged), which fixed the flaky `restart_863`. TESTED on the head with main merged: `cargo test --locked -p busfactory-rigyard-offrig --no-fail-fast -- --test-threads=4 --nocapture`, 172 passed, 0 failed (the 168 of job 01a2c0f9 plus the four settle order tests), and `cargo clippy --locked --all-targets --no-deps -- -D warnings` clean, both in depot job 01a2c22b-1b15-7207-bff2-7e08f00bbedb. Before that, `restart_863` ran 15 times in job 01a2c224-8365-75a8-9db7-716906e0c2bf, 15 of 15 green. All of it is rung 3 (my fake far end): lines 1 and 2 stay UNPROVEN for a real worker and the real client, as above.
