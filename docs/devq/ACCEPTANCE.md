# devq final acceptance (#424)

What I checked before calling devq done, what I measured, and what I couldn't check. Dates are 2026-12-08.

devq is a **preview**. Everything that needed a real Swarm ran on a two node lab (Docker-in-Docker on one x86_64 host, MARS, Engine 29.10.1; Swarm sees 2 and 4 CPUs). No physical second host was used.

## Where it ran

| Kind | What | Result |
|---|---|---|
| tests, fake backend and mock Docker API | every devq test target of `aibus-devq-core`, `aibus-devq`, `aibus-devq-runner`, the devq tests of `aibus`, `aibus-mcp`, `aibus-tui` and `aibus-core`, and the lock floor test | 211 passed, 0 failed, on x86_64 in a container |
@@LABTABLE@@

## The acceptance matrix (#409, section 8)

Test names are files under a crate's `tests/`. "lab" is `tools/devq-lab/accept-424.sh` unless another script is named.

| ID | Test | Checked by | Result |
|---|---|---|---|
| AT-01 | Two worker capacity saturation | `devq_cli_414`, `reliability_419`; lab: ten 2 CPU jobs on 6 CPUs, and `crash-419` from the nodes' own events | @@01@@ |
| AT-02 | Capacity release | `devq_cli_414`; lab | @@01@@ |
| AT-03 | Fragmentation | `acceptance_424`; lab | @@01@@ |
| AT-04 | Impossible request | `coordinator_412`; lab, `demo-414` | @@01@@ |
| AT-05 | Uncommitted worktrees | `devq_snapshot_415`, `runner_416`; lab: five trees, five results | @@01@@ |
| AT-06 | Resource hard limits | `swarm_mapping_413`; `test-413` (cgroup), `logs-417` (memory kill) | @@06@@ |
| AT-07 | Exit propagation | `logs_417`, `runner_416`; lab | @@01@@ |
| AT-08 | Queued and running cancel | `coordinator_412`, `swarm_mapping_413`; lab over CLI, MCP and the screen | @@01@@ |
| AT-09 | Coordinator crash | `reliability_419`; lab, `crash-419` | @@09@@ |
| AT-10 | Worker or manager loss | `coordinator_412`, `reliability_419`; `crash-419`, `reliability-419` | @@10@@ |
| AT-11 | Logs and artifacts | `artifacts_417`, `logs_417`, `extract_safety_415`; lab: digests, `logs-417` | @@01@@ |
| AT-12 | Idempotency | `coordinator_412`, `reliability_419`; lab: five submits at once | @@01@@ |
| AT-13 | Quotas and access | `coordinator_412`, `reliability_419`, `acceptance_424`; lab: refusals, secret modes, no Docker socket | @@01@@ |
| AT-14 | Client parity | `mcp_devq_420`, `devq_tools_420`, `devq_421`, `devq_422`; lab: CLI, MCP and screen on one pool | @@01@@ |
| AT-15 | Local only | `devq_snapshot_415`; lab: no remote in any worktree | @@01@@ |
| AT-16 | Cleanup | `gc_417`, `reliability_419`; lab: no devq service or secret left, a foreign one untouched | @@01@@ |
| AT-17 | Shared host caveat | `swarm_mapping_413` (guard comes off capacity), `devq_421` (reservations are never shown as use); the guard itself in the #410 spike | passed |
| AT-18 | Screen recovery | `devq_screen_421`, `devq_421`, `devq_422`; lab: terminal restored | @@01@@ |
| AT-19 | Long wait | `coordinator_412`, `devq_cli_414`; lab | @@01@@ |
| AT-20 | No false success | `logs_417`, `artifacts_417`; lab: a missing required artifact | @@01@@ |

The five clients are five principals with their own tokens and worktrees, four on the CLI and one on `busfactory mcp --devq`. The MCP one is a script speaking JSON-RPC, not an agent product.

## Section 6.1 targets

`tools/devq-measure.sh` on MERCURY (arm64 Linux VM, the container fenced to 4 CPUs and 6 GiB), through the benchmark queue with no other container running. Release build. The coordinator ran over the **fake backend** (or no backend at all) and **loopback**, so there's no Swarm, image pull or network in any of these. They say what the coordinator costs, nothing about a pool.

@@MEASURE@@

Times on the real Swarm (placement, recovery after a kill) are in the lab transcripts. They're observations on a busy host, not benchmarks, and I don't quote them as targets met.

## Not checked

These are exceptions to #424's criteria. I filed no follow-up issues for them (no new issues was the instruction); they're recorded here and in [DEFERRED.md](../DEFERRED.md), and the first two rest on the owner's answers of 2026-12-08.

* **Physical multi-host Swarm.** Lab only. Overlay networking between real machines, firewalls, clock skew and the DEPLOY walkthrough are untried.
* **A live agent client.** No real MCP client product was connected to `busfactory mcp --devq`; the example configuration is untried in one.
* **Other engines and architectures.** Only Engine 29.10.1 on x86_64 is qualified. Engines before 29 take no jobs (MARS itself runs 26.1.5, so it can't be a worker). arm64 workers are untried.
* **A LAN, 2 to 10 real workers, 20 jobs really executing.** The pool sized numbers above are the fake backend's.
* **Bounded memory for log handling and downloads** isn't measured, only enforced by the limits' tests. Neither is the screen's or the CLI's responsiveness under load.
* **The systemd unit and registry commands** in DEPLOY, and a non-Linux client.

## Release readiness

* devq ships inside `busfactory`; there's no `devq` executable and no second repository. The runner image is built by whoever runs the pool from `docker/devq-rust/Dockerfile`.
* No workflow file under `.github/` changed for devq, and there's no remote Gitea Actions change.
* The release is 0.3.0, cut once the whole milestone is on main, with its CHANGELOG written then. Its notes should say: devq is a preview, Engine 29 with only 29.10.1 qualified, lab only, no live agent client checked.
* Upgrading a pool: a runner image has to run as uid 10001 (the reference one does), because the attempt's secrets are now readable by that user only.
