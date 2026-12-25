# depot final acceptance (#424)

What I checked before calling depot done, what I measured, and what I couldn't check. Dates are 2026-12-08.

depot is a **preview**. Everything that needed a real Swarm ran on a two bus lab (Docker-in-Docker on one x86_64 host, MARS, Engine 29.10.1; Swarm sees 2 and 4 CPUs). No physical second host was used.

## Where it ran

| Kind | What | Result |
|---|---|---|
| tests, fake backend and mock Docker API | every depot test target of `busfactory-depot-core`, `busfactory-depot`, `busfactory-depot-runner`, the depot tests of `busfactory`, `busfactory-mcp`, `busfactory-tui` and `busfactory-core`, and the lock floor test | 211 passed, 0 failed on x86_64 in a container, before the staging fix; its own test and the CLI, luggage and MCP targets passed again after it |
| lab, `test-413` | the Swarm backend on a real Swarm | passed, 8 of 8 ([transcript](data/413-lab-20261208T162711Z.log)) |
| lab, `demo-414` | two clients, queueing, restart, cancel | passed ([transcript](data/414-demo-20261208T164313Z.log)) |
| lab, `reliability-419` | the Swarm's own behaviour under flood and partition | passed ([output](data/424-reliability-419.log)) |
| lab, `crash-419` | the coordinator killed at every stage, a bus and the manager lost | passed ([transcript](data/419-crash-20261208T171519Z.log)) |
| lab, `runner-416` | the reference image building real source | passed |
| lab, `logs-417` | logs, results and parcels end to end, a proven memory kill included | passed |
| lab, `accept-424` | five clients over CLI and MCP, and the screen, with runners | passed on its fourth run ([transcript](data/424-accept-20261208T182526Z.log)). Earlier runs hit my harness (bus storage), the staging refusal (fixed here) and a bus still pulling the image (both buses are warmed first now) |

## The acceptance matrix (#409, section 8)

Test names are files under a crate's `tests/`. "lab" is `tools/depot-lab/accept-424.sh` unless another script is named.

| ID | Test | Checked by | Result |
|---|---|---|---|
| AT-01 | Two bus capacity saturation | `depot_cli_414`, `reliability_419`; lab: ten 2 CPU passengers on 6 CPUs, and `crash-419` from the buses' own events | passed (tests, `accept-424`) |
| AT-02 | Capacity release | `depot_cli_414`; lab | passed (tests, `accept-424`) |
| AT-03 | Fragmentation | `acceptance_424`; lab | passed (tests, `accept-424`) |
| AT-04 | Impossible request | `coordinator_412`; lab, `demo-414` | passed (tests, `accept-424`) |
| AT-05 | Uncommitted worktrees | `depot_luggage_415`, `runner_416`; lab: five trees, five results | passed (tests, `accept-424`) |
| AT-06 | Resource hard limits | `swarm_mapping_413`; `test-413` (cgroup), `logs-417` (memory kill) | passed (tests, `test-413`, `logs-417`) |
| AT-07 | Exit propagation | `logs_417`, `runner_416`; lab | passed (tests, `accept-424`) |
| AT-08 | Queued and running cancel | `coordinator_412`, `swarm_mapping_413`; lab over CLI, MCP and the screen | passed (tests, `accept-424`) |
| AT-09 | Coordinator crash | `reliability_419`; lab, `crash-419` | passed (tests, `crash-419`) |
| AT-10 | Bus or manager loss | `coordinator_412`, `reliability_419`; `crash-419`, `reliability-419` | passed (tests, `crash-419`, `reliability-419`) |
| AT-11 | Logs and parcels | `parcels_417`, `logs_417`, `extract_safety_415`; lab: digests, `logs-417` | passed (tests, `accept-424`) |
| AT-12 | Idempotency | `coordinator_412`, `reliability_419`; lab: five submits at once | passed (tests, `accept-424`) |
| AT-13 | Quotas and access | `coordinator_412`, `reliability_419`, `acceptance_424`; lab: refusals, secret modes, no Docker socket | passed (tests, `accept-424`) |
| AT-14 | Client parity | `mcp_depot_420`, `depot_tools_420`, `depot_421`, `depot_422`; lab: CLI, MCP and screen on one fleet | passed (tests, `accept-424`) |
| AT-15 | Local only | `depot_luggage_415`; lab: no remote in any worktree | passed (tests, `accept-424`) |
| AT-16 | Cleanup | `gc_417`, `reliability_419`; lab: no depot service or secret left, a foreign one untouched | passed (tests, `accept-424`) |
| AT-17 | Shared host caveat | `swarm_mapping_413` (guard comes off capacity), `depot_421` (seat_reservations are never shown as use); the guard itself in the #410 spike | passed |
| AT-18 | Screen recovery | `depot_screen_421`, `depot_421`, `depot_422`; lab: terminal restored | passed (tests, `accept-424`) |
| AT-19 | Long wait | `coordinator_412`, `depot_cli_414`; lab | passed (tests, `accept-424`) |
| AT-20 | No false success | `logs_417`, `parcels_417`; lab: a missing required parcel | passed (tests, `accept-424`) |

The five clients are five principals with their own tokens and worktrees, four on the CLI and one on `busfactory mcp --depot`. The MCP one is a script speaking JSON-RPC, not a driver product.

In that run ten 2 CPU passengers from the five clients met 6 CPUs: 3 ran, 7 waited as `pending_capacity`, and all ten ran on both buses without being sent again. Cancel worked from the CLI, MCP and the screen. Recovery after a killed coordinator was checked through the CLI only: the screen's reconnect is covered by tests, and the MCP server across a coordinator restart isn't checked at all.

## Section 6.1 targets

`tools/depot-measure.sh` on MERCURY (arm64 Linux VM, the container fenced to 4 CPUs and 6 GiB), through the benchmark queue with no other container running. Release build. The coordinator ran over the **fake backend** (or no backend at all) and **loopback**, so there's no Swarm, image pull or network in any of these. They say what the coordinator costs, nothing about a fleet. [Raw output](data/424-measure-mercury.log).

| Target | Measured | Verdict |
|---|---|---|
| 2 to 10 buses, 20 executing, 100 queued, nothing above seat reservations | 10 fake buses, 20 running, 100 waiting, none above its seat reservations | held on the fake fleet only |
| Coordinator idle RSS 64 MiB at most | 11.7 MiB serving, 12.5 MiB with 100 queued passengers | met |
| Status and list P95 250 ms at most with 100 queued | status 0.16 ms, list 0.46 ms (1000 calls each); list 0.72 ms (112 calls) during a 512 MiB submit | met on loopback, **LAN not measured** |
| Capacity changes seen within 5 s | passenger end to the next one running: p50 1.03 s, max 1.04 s (30 rounds) | met on the fake fleet |
| Restart recovers every passenger within 30 s, no duplicates | open, reconcile and list 120 passengers: max 31 ms (5 restarts), 0 services created by them | met on the fake fleet |
| Bounded memory during luggage upload | 512 MiB of random bytes: coordinator peak 15.4 MiB, 12.2 s for pack, send and check | met for upload; download and log handling not measured |

Times on the real Swarm (placement, recovery after a kill) are in the lab transcripts. They're observations on a busy host, not benchmarks, and I don't quote them as targets met.

## Not checked

These are exceptions to #424's criteria. I filed no follow-up issues for them (no new issues was the instruction); they're recorded here and in [DEFERRED.md](../DEFERRED.md), and the first two rest on the owner's answers of 2026-12-08.

* **Physical multi-host Swarm.** Lab only. Overlay networking between real machines, firewalls, clock skew and the DEPLOY walkthrough are untried.
* **Recovery over MCP and the screen on a real fleet.** See under the matrix.
* **A live driver client.** No real MCP client product was connected to `busfactory mcp --depot`; the example configuration is untried in one.
* **Other engines and architectures.** Only Engine 29.10.1 on x86_64 is qualified. Engines before 29 take no passengers (MARS itself runs 26.1.5, so it can't be a bus). arm64 buses are untried.
* **A LAN, 2 to 10 real buses, 20 passengers really executing.** The fleet sized numbers above are the fake backend's.
* **Bounded memory for log handling and downloads** isn't measured, only enforced by the limits' tests. Neither is the screen's or the CLI's responsiveness under load.
* **The systemd unit and registry commands** in DEPLOY, and a non-Linux client.

## Release readiness

* depot ships inside `busfactory`; there's no `depot` executable and no second repository. The runner image is built by whoever runs the fleet from `docker/depot-rust/Dockerfile`.
* No workflow file under `.github/` changed for depot, and there's no remote Gitea Actions change.
* The release is 0.3.0, cut once the whole milestone is on main, with its CHANGELOG written then. Its notes should say: depot is a preview, Engine 29 with only 29.10.1 qualified, lab only, no live driver client checked.
* Upgrading a fleet: a runner image has to run as uid 10001 (the reference one does), because the trip's secrets are now readable by that user only.
