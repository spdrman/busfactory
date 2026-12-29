# RY-03 evidence

Kinds: INSPECTED (read at the pin, permalink in FINDINGS.md), TESTED (I ran it, command and depot job id given), PROPOSED, UNKNOWN. Pins: Depot `a773aaf17ece85e9f49323e526e1b73f50576d1f`, Offrig v0.11.3 `37fc3e412b4085fe1c1d673aaec9d5f329b06637`, Wave Factory `709816c7d34da9d44b962ac74896719bfb0a7aa1`. Creating this folder proves nothing by itself.

## Rungs

1. Two-ended (client passenger plus a far end with its own engine): cannot run today. TESTED probe: uid 10001, no Docker or Podman socket, user namespaces refused, cgroup tree read-only, no peer between passengers (job 01a2c06d-aac7-71d3-bb02-a7750c2b3ff7, STAGE capability_probe; busfactory #879, #882, #874).
2. One passenger, real worker: tried. `offrig _loopback --worker offrigd -- CMD` runs a real client and a real `offrigd` in one passenger, and upstream's integration target drives the real `offrigd` through a fake provider. Neither goes over SSH, syncs a worktree through a real rig or reports a different host.
3. Simulator: `scripts/offrig-sim.py` speaks the argv, NDJSON, report and exit-code contract. It proves my harness and nothing about Offrig.

## Acceptance lines

| line | verdict | rung that produced the evidence | what exists |
|---|---|---|---|
| 1 destination differs | UNPROVEN | rung 3 for the harness, rung 2 cannot differ | The identity check ran against the simulator (job 01a2c07b-7ddd-73fb-af02-7c77a55e21b0). On rung 2 the worker reports the client's own host name and container (T06), so it cannot prove a different destination. Needs rung 1. |
| 2 dirty, untracked and ignored files | UNPROVEN | rung 3 for the harness, rung 2 partly | Harness case `case-03-files.sh` ran against the simulator. Upstream's `sync_m3` tests (git-tracked precedence, include jail, ignore rules) passed through a real worker with a fake provider (the 3 `sync_m3` tests inside the 14 of 14 of the integration target, job 01a2c06d-aac7-71d3-bb02-a7750c2b3ff7). The write-back test failed in 2 of 3 full runs, passed in the third, and failed in every isolated overlayfs run, so write-back behaviour is not established (FINDINGS, gap 3). |
| 3 stream complete and ordered, exit codes 0, 1, 101 | UNPROVEN | rung 2 for exit codes only | A real worker passed 0, 1, 7 and 101 through unchanged (T06, via `_loopback`, not via `offrig run`). No `--json=stream` run with output events reached a real worker, so stream completeness, order and the `run_start` and `run_complete` fields are UNPROVEN. The simulator checks my stream checker only. |
| 4 three disconnect moments, zero local execution | UNPROVEN | rung 2 partly, rung 3 for the harness | Before start, real client: unknown rig and unreachable Docker rig each ended with exit 125, a bare `error` event and no marker file (T04, T05). Upstream's `silent_child_is_killed_when_worker_session_closes` passed. Mid-run and write-back disconnects over a real transport were not run, and nothing was seen to run locally in anything I ran. The gate R decision stays UNPROVEN, and RY-11 is not held by this ticket. |
| 5 unsupported combinations listed | UNPROVEN | inspection | `unsupported.csv` has 12 rows from source (INSPECTED) and the guard refuses them (27 argv cases through the depot). I did not see a real rig refuse any of them. |
| 6 simulator and upstream tests green | FAIL as written | rung 3 and upstream | Simulator and harness self-tests: green (job 01a2c07b-7ddd-73fb-af02-7c77a55e21b0: 87, 38 and 27 checks, 0 failed). Upstream at the pin: unit filters 40 passed, 0 failed; integration target green only once in three full runs (jobs 01a2c059-c76a-7238-a27a-d9364d26edc4, 01a2c060-b498-772b-a556-98f45d9eade4 failed, 01a2c06d-aac7-71d3-bb02-a7750c2b3ff7 passed), so the line is not met. |

## Update 2026-12-29: rung 2 with a real worker

Rung 2 now covers the pinned client library against a real `offrigd`, see `RUNG-2.md` (jobs 01a2c357-53e3-7604-be32-aad8a8debd4f and 01a2c368-dd11-75c9-bf8d-bd44c587ab9a). Verdicts after it: line 1 UNPROVEN (same host), line 2 PASS (rung 2), line 3 PASS (rung 2, CLI NDJSON encoding not run), line 4 UNPROVEN (client death and a missing worker are covered, a dropped network or a killed SSH master is not), line 5 UNPROVEN, line 6 FAIL as written, now with the cause TESTED: a same-size edit made inside one timestamp tick of the sync is not written back, which is also why upstream's write-back test is flaky. Two statements further up are withdrawn: the failure is not about overlayfs, and the `TMPDIR` run proved nothing, because that test uses `/tmp` whatever `TMPDIR` says. The table above is the earlier state; `acceptance.csv` is current.

## What I did not try

A real SSH transport, a real container engine, killing an SSH master, dropping a network, a mid-run or write-back disconnect on a real worker, daemon-mode runs of `offrig run` over a real rig, packet capture for telemetry (the telemetry line rests on `telemetry status` and on the source build having no keys, T03), the release binaries (checksums only, never executed), and any timed measurement.

## UNKNOWN

- Whether the write-back failure comes from overlayfs, timing or the product.
- Whether a killed SSH master kills the remote command (worker.rs:78-110 drops its handle only on a client close).
- Whether every Offrig-side failure on a real rig reaches the stream as an `error` event.
- Whether the depot will host rung 1 (needs #879, #882, #874).

## Jobs

| what | job |
|---|---|
| red tests first, all failing | UNPROVEN: the passenger is 01a2c037-0f3e-7474-a219-1a54b6d9ede9 (I had a wrong id here before), and it ended succeeded because its `RUN_EXIT` reads the exit of `tail`, not of the tests. No log of it is committed, so the red state is not shown. The tests were committed before the scripts (c7f99e9f, then e9713038). |
| harness, simulator and fixture self-tests green | 01a2c07b-7ddd-73fb-af02-7c77a55e21b0 |
| Offrig pin, checksums, build, probes, real worker, upstream tests | 01a2c060-b498-772b-a556-98f45d9eade4 and 01a2c06d-aac7-71d3-bb02-a7750c2b3ff7 |
| depot capability probe | 01a2c06d-aac7-71d3-bb02-a7750c2b3ff7 STAGE capability_probe |

Raw outputs: `evidence/`. The two `real-*.ndjson` files are the real client's error events, with no host names or secrets in them.
