# RY-05: shared resource admission and fairness

Pin: Depot main `a773aaf17ece85e9f49323e526e1b73f50576d1f`. This work is stacked on RY-04 (#887, branch `ry-04-job-receipt-schema`). Evidence kinds follow the EPIC: INSPECTED (read in source at a pinned commit), TESTED (run through the depot, job id given), PROPOSED, UNKNOWN. Nothing here is PASS without a job id. Nothing was timed, nothing ran on MERCURY, and every number below is a count, an order or a tick of a logical clock.

## What is in the PR

| What | Where |
|---|---|
| New crate: ledger, planner, model | `crates/busfactory-rigyard-admission/` |
| The policy, written before the code | [fairness-policy.md](fairness-policy.md) |
| Every wait and refusal with its test | [reasons.md](reasons.md), [reasons.csv](reasons.csv) |
| Simulator traces of the 20 client trace, seeds, and the depot logs | [evidence/](evidence/) |

The crate has no caller yet. It fills `intent.host_limit` and `intent.reservation_id` of the RY-04 attempt (a test writes an admitted job's counter into a real journal and reads it back). Wiring it behind a flag into the process launcher is RY-06 and the cutover is RY-08, so today there is nothing to switch off: the rollback is to not call it, and its state is one SQLite file that no other component reads.

## Acceptance

| # | Line | Result | Evidence |
|---|---|---|---|
| 1 | Across two or more client processes, reservations never exceed capacity (property tests and the 20 client trace against the simulator) | PASS | Three tests start 2 and 4 real client processes (the test binary re-run as a child) that share one ledger file, each submitting, admitting and releasing 12 to 20 jobs. An independent witness (one marker file per running job, counted by the job itself) never saw more than the bound (2 for memory, 3 and 1 for slots), and a gate holds the first admitted jobs until exactly `bound` are live. The event log is replayed outside the crate and agrees. 24 seeds of random operations (1231 submissions, 440 admissions during the runs, 163 refusals) check the ledger after every step and replay the events at the end. The 20 client trace ran on two slots, one slot and two slots lowered to one: 60 of 60 admitted and finished, never above the limit, 0 starts over the limit in force. Job 01a2c0cf-caf7-715b-91ed-99ca6ec93d39 (68 tests, 0 failed). Red first, on the stubs, for the first 67 of them: job 01a2c0a2-bb12-7488-aa46-6b59b12dfa22 (63 failed, 4 passed). The kill test (below) was added after the code, so it was not red first. Negative controls: removing the slot check and the stale check fails 17 tests (01a2c0b6-fc67-7556-9de0-f93f4e6a0e4e), and a deferred instead of immediate transaction makes the process tests fail with `database is locked` (01a2c0be-097e-76ef-8a9a-825e7bd8e80c) |
| 2 | Aliased names for one physical host share one ledger entry | PASS | `two_aliases_of_one_machine_share_one_entry_857`: two names, one machine id, one host view with both aliases, 2 slots shared (the third job waits with "2 of 2 in use"). An unrelated alias gets its own entry, and an alias that moves to another machine follows it (event `ALIAS`). Caveat: the machine id comes from the probe, and the probe here is a fake. What a real host reports is PROPOSED below, not tested. Job 01a2c0cf-caf7-715b-91ed-99ca6ec93d39 |
| 3 | A stale probe blocks new reservations, and the reason says so; a fresh probe resumes admission | PASS | Fresh at age 60, blocked at 61 with the numbers in the reason, admission resumes with the probe taken at 62. A failed probe blocks with its reason and a success clears it, a flapping probe admits only while it is up (7 admitted at the 4 odd ticks, none at the even ones), an older probe never replaces a newer one, running work is untouched by all of it. Same job |
| 4 | Lowering the limit from two slots to one admits nothing new until running work drops below it, and running work is untouched | PASS | `lowering_two_slots_to_one_admits_nothing_new_and_touches_nothing_running_857`: the two reservations are identical before and after, the new job waits with "the limit is 1 and 2 slots are in use", still waits at 1 in use (full), starts at 0 with `limit_in_force` 1. The same for the memory headroom. In the 20 client trace the limit drops after the 6th job is done and every later start shows `running=1 limit=1`. Same job |
| 5 | An impossible request is refused with the constraint named; a feasible-but-busy request waits with a reason | PASS | 6 refusal tests with exact strings (slots, CPU, memory, GPUs, device, label), every failed constraint is named and not only the first, a job with no host named is refused only when every host refuses it, a limit of 0 pauses instead of refusing, and a reduction that makes a queued job impossible refuses it at the next round. 12 wait or blocked tests, one per code, table in [reasons.md](reasons.md). Same job |
| 6 | No starvation: a large job submitted amid a stream of small ones starts within the stated bound, in ticks of the logical clock | PASS in the simulator | One large job (6 GiB, 10 ticks) among 200 small ones (one per tick, 4 ticks each, a host that the stream keeps full): aging 20, it waited 21 ticks against a stated bound of 30. Negative control with aging off: it starts at tick 201, after the stream ended at tick 199. The bound `aging + (ahead + 1) * longest job` is checked for every job of the 20 client trace (all three phases) and of 24 random workloads. The bound is argued in [fairness-policy.md](fairness-policy.md) and holds for one host with a fresh probe and unchanged limits, which is how it was tested. Same job |

Gate L and gate F: this is functional evidence for the admission part of them (excess work never admitted, stop on reduction). Both gates stay **UNPROVEN**: RY-06, RY-07, RY-08, RY-13 and RY-14 are not done, and this crate has no caller.

## The 20 client trace

The workload is RY-01's. I did not copy its files: the generator (seed 20261228, the same LCG) is ported to a test helper, and a test compares the sha256 of its 60 job lines with the digest of RY-01's `workload.json` at the head of #883 (`89d54d5`), `740c0891...96ff4`. 20 clients, 10 per project, 3 jobs each, the next one submitted when the previous one ended. Project A jobs are small (1 CPU, 1 GiB, 2 to 4 ticks), project B jobs are large (1 CPU, 3 GiB, 6 to 12 ticks). The full logs are in [evidence/sim-traces.txt](evidence/sim-traces.txt).

| Phase | Slots | Ticks | Max running | Starts over the limit in force | Admitted / finished | Longest wait A / B |
|---|---|---|---|---|---|---|
| two_slots | 2 | 189 | 2 | 0 | 60 / 60 | 15 / 87 |
| one_slot | 1 | 372 | 1 | 0 | 60 / 60 | 31 / 177 |
| reduce | 2, then 1 after 6 jobs done | 361 | 2 | 0 | 60 / 60 | 30 / 166 |

For comparison, RY-01 found 191, 373 and 349 ticks on Depot's coordinator (FIFO order) and 1 start over the limit in the reduce phase. The tick counts differ a little because the order differs (small first, large ones wait until they age at 120 ticks), the zero in the "starts over the limit" column is the point. Two runs of each phase give the same trace.

## Tests

| File | Tests | What it covers |
|---|---|---|
| `ledger_857.rs` | 41 | aliases, probes, reductions, every reason, host limit counter into the journal, conversion from a job, idempotent submit, cancel, release, fencing, forged ledger |
| `fairness_857.rs` | 11 | order across projects, principals and agents, priority, short before large, aging, no banking, backfill, an aged job closing its host |
| `sim_857.rs` | 7 | the 20 client trace in three phases, the starvation bound and its negative control, equal turns for two projects |
| `props_857.rs` | 3 | 24 seeds of random operations, the same seed twice, 24 random workloads against the bound |
| `procs_857.rs` | 4 (+1 helper entry) | real client processes sharing one ledger, and 12 clients killed with SIGKILL at different moments |
| `reasons_857.rs` | 1 | the reason table against the enums |

Command (from the worktree): `busfactory depot run --project busfactory --profile unit-test --timeout 90m --cache-key ry05 -- cargo test --locked -p busfactory-rigyard-admission --no-fail-fast -- --nocapture --test-threads=1`. The workspace guard for the new crate (`every_crate_forbids_unsafe_code` and the 16 others) passes: job 01a2c0ca-96fb-75c7-9fa0-a208a8a2ee98.

Seeds of the property tests: 1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233, 377, 610, 987, 1597, 2584, 4181, 6765, 10946, 17711, 28657, 46368, 20261228. Per seed counts are in [evidence/property-seeds.txt](evidence/property-seeds.txt).

## What the ledger checks about itself

`check()` replays the reservations in grant order and compares what each one recorded as running before it (slots, CPU, memory, GPUs) with what the replay says, and checks the recorded limit and allowed capacity, the device holds against the open reservations, and that a ticket is admitted exactly when it holds an open reservation. A test edits one number in the file by hand and expects the report. Values never go negative (unsigned in Rust, `CHECK` constraints in SQLite) and a device has one holder at a time (primary key).

## Decisions I made (mine, not a panel's, none of them needed anybody else)

| | Decision | Alternatives | What it gives up |
|---|---|---|---|
| 1 | One SQLite file, any process writes it in an immediate transaction, the owner generation is a fence checked inside each write | a daemon that is the only writer (needs IPC and a lifecycle, RY-08); lock files | no daemon means each client does planning work under the write lock, fine for hundreds of tickets, UNKNOWN beyond |
| 2 | Hosts keyed by the machine id a probe reports, names are aliases | config declared alias groups | a wrong machine id merges two machines; an alias with no probe waits |
| 3 | Aged first, then priority, short before large, then least used project, principal and agent | strict FIFO (what Depot does); weighted fair queueing on durations | needs no duration guess, but a large job waits until it ages when small ones keep coming |
| 4 | An aged job that waits for capacity closes the host to the others, which is what makes the bound | reserving capacity for it (needs durations); no bound | capacity sits idle while the host drains, and `aging_ticks` is the dial |
| 5 | A reservation is held until `release`, nothing expires | a lease with a clock | a client that vanished leaves its reservation until RY-08 and RY-09 decide (an expiry never proves the process ended) |
| 6 | Impossible is judged against the limits in force, so a reduction can refuse a queued job; a limit of 0 pauses | refuse only on hardware | a user may have to resubmit after a reduction |
| 7 | Measured free memory is not used, only the reserved sum | read the free memory of the host | interactive load outside Rigyard is covered by headroom only (UNKNOWN until RY-06 has cgroup accounting) |

## Not proven

* UNKNOWN: what a real host reports as its machine id. PROPOSED: `/etc/machine-id` on Linux and the platform UUID on macOS, read by whatever RY-06 builds as the probe. No real probe exists here.
* TESTED: a client killed with SIGKILL at any moment leaves a consistent ledger. 12 clients that submit, admit and release in a loop were killed at different points after 7, 14, 21 ... events (job 01a2c0cf-caf7-715b-91ed-99ca6ec93d39, 5 of the 12 died holding a reservation, which stays held as designed). After each kill `check()` is empty and the replay agrees. UNKNOWN: an OS crash or a power loss (the file is `synchronous=FULL`, but I did not cut power), the ledger on a network filesystem (SQLite locking), and thousands of queued tickets (every round loads the whole queue).
* UNPROVEN: that nothing starts over the limit when a *different* component starts work (a caller that skips admission). That is the flag and cutover work of RY-06 to RY-08.
* PROPOSED: the defaults (aging 120 ticks, small means 1 CPU and 2 GiB, probe age limit 60, headroom 1 CPU and an eighth of the RAM, slots equal to the CPU count). They are reasoning, not measurements. The timed phase is where they get checked.
* The bound is proven by argument and checked on one host. With a job that names no host and two hosts, I did not state a bound.
* The third process test (`two_processes...one_slot`) hung instead of failing in the deferred transaction negative control, because its parent waits for a worker that died. I cancelled that job. The real code does not do this, but the test needs a guard if it is ever extended.
* Gates L and F stay UNPROVEN, see above. Contrast and WCAG do not apply, there is no UI.

## What this unblocks

RY-06 (#858) can ask the ledger for a reservation and bound the process it launches by what was granted. RY-11 (#863) can use the per host ledger and the refusal reasons for target choice. RY-08 (#860) owns `claim_generation` and the drain of a cutover.

## WRAPPER-CHECK

Every new item names its test (reuse, invariant, conversion, contract, grouping) or is inlined.

* `size`, `cpus`, `gpus` (model): reuse, each used by both `Reason` and `Constraint` formatting.
* `Who`, `Refusal`, `Verdict`, `Limits`, `Fairness`, `Request`, `Probe`, `Held`, `Grant`: grouping, fields that vary together.
* `Submission::from_job`: conversion (job to ticket). `Submission`, `Status`, `Admitted`, `HostView`, `Event`, `Reason`, `Constraint`, `ProbeResult`: contract, the public API of the crate.
* `HostState`, `Waiting`, `World`, `Decision`: contract, the input and output of the pure planner that the ledger and the property tests both call.
* `usage_keys` (planner, submit, admit), `weight` (planner, admit), `blocked` (judge, host view), `reservation_id` (planner, ledger): reuse.
* `Ledger::write` (fence and immediate transaction for every change) and `Ledger::read` (one snapshot per read): invariant. `event`, `meta`, `fairness_of`, `load_world`, `status_in`, `refuse`, `admitted_row`, `json_column`, `uuid_column`, `column_error`, `int`, `uint`, `small`, `stored_generation`: two or more callers each, or a conversion between SQLite and the types.
* `judge`, `decide` (planner): one caller each, kept as separate functions because each is about a hundred lines of rules that the property tests exercise through `plan`. Flagging them: if you want them inlined into `plan` I will.
* `is_aged`: reuse (the order key and the drain rule). The order key, the small test, the priority rank, the usage catch up and the schema text are inlined at their one caller.
* Test-only helpers live under `tests/`.
