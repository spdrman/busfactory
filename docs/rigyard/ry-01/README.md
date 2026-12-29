# RY-01: Depot inventory and the 20-client trace

Pin: Depot main `a773aaf17ece85e9f49323e526e1b73f50576d1f`. Evidence kinds are kept apart: INSPECTED (read in source), TESTED (run through the depot, job id given), PROPOSED, UNKNOWN. Nothing is PASS without a job id.

## Files

| What | Where |
|---|---|
| Map, machine readable | [map.csv](map.csv) (1108 rows: id, crate, module, container, name, kind, file, line, class, role, ry17, reason) |
| Map, readable | [map.md](map.md) |
| Issues 822 and 823 | [issues-822-823.md](issues-822-823.md) |
| Golden ledger of the trace | [trace-ledger.json](trace-ledger.json) |
| Extractor, rules, builder, checker | `tools/rigyard/ry-01/{pub_items,map_rules,build_map,render_map,check_map}.py` |
| Trace workload, fixtures, simulator, replay | `tools/rigyard/ry-01/trace/` |
| Trace against the fake backend | `crates/busfactory-depot/tests/trace_853.rs` |

## The map

What counts as a public item: a bare `pub` fn, struct, enum, union, trait, type, const, static, mod, `pub use` (one row per leaf), an inherent `impl` associated fn, const or type, and the fns, types and consts of a pub trait, outside `#[cfg(test)]`. `pub(crate)`, `pub(super)` and `pub(in ..)` are not public. Fields and enum variants belong to their type's row. Trait impl members belong to the trait row. The two macro-generated items of `id!` (`TicketId`, `TripId` and their `new`) and the `tokio::task_local!` static are handled by name in the extractor.

The class is PROPOSED: it is my reading of the inspected source, by file and by name pattern (`map_rules.py`). Rows flagged `RY-17` are retire items that exist because of Swarm. The retire list is for the review panel named in the EPIC.

The check (`check_map.py`) re-reads the source, compares the id set with `map.csv`, and reports missing, stale and duplicate rows, rows with a bad class, an empty reason or a bad flag, and any `.rs` file the module walk did not reach. It also cross-counts `pub` item lines with a separate line regex per file. `--self-test` proves the comparison is not vacuous: dropping a row, adding a row and repeating a row are each reported.

Command (depot, from the worktree): `busfactory depot run --project busfactory --profile unit-test --timeout 90m --cache-key ry01-map -- python3 -I tools/rigyard/ry-01/check_map.py . docs/rigyard/ry-01/map.csv --self-test`

Runs of that command: red against the header-only map, 01a2c03a-057f-718b-9b77-6d8a01279f17 and 01a2c03b-2b0e-74e2-aa51-47e034323079 (both failed), then green, 01a2c03c-8364-70a2-aa64-72eec1b3f3c1 (succeeded). The checker is my own text scan, so a `pub` item that only a macro expands to is not seen by it; a compiler based listing would be the stronger check.

Limits, all UNKNOWN until a compiler-based listing is run: a `pub` item inside a private module that is never re-exported counts as a row with `module_chain_public` = no in the raw listing; items produced by a macro other than the two above would be missed (the line cross-check and a search for `macro_rules!` found none in the three crates).

## The 20-client trace

20 clients, 10 on project A (small workspace, 3 crates) and 10 on project B (large workspace, 12 crates). Each client runs 3 jobs in order (`check`, `test`, `test-all`); the next job is submitted when the previous one ended. All first jobs arrive at tick 0. Phases: `two_slots`, `one_slot`, and `reduce` (two slots, lowered to one after 6 jobs are done). Inputs are pinned in `workload.json`: Depot commit, toolchain 1.89.0, seed, and the sha256 tree digests of the generated fixtures (`gen_fixtures.py`, std-only crates, no network).

Three ways to run it, all on a logical clock, none timed:

1. `sim.py`: a discrete simulator with two policies (`fifo`, `project-fair`).
2. `replay.py`: 20 real client processes against a built-in counting admission (`--launcher counter`), no admission (`--launcher none`), or any wrapper command (`--launcher "<prefix>"`), so Wave Factory's wrapper and Rigyard can be replayed unchanged. Order is judged from a sequence-numbered event log, not from time.
3. `trace_853.rs`: the real `Coordinator` on the fake backend (`fake.rs`) with a `FakeClock` that moves one tick per round. Two slots are two one-CPU buses; lowering to one drains the second bus.

### TESTED

| What | Command | Depot job | Result |
|---|---|---|---|
| Python self-test, red against no admission | `python3 -I tools/rigyard/ry-01/trace/selftest.py --launcher=none` | 01a2c042-d91b-709b-a469-16d22b6f9a52 | FAIL as intended: up to 20 at once against a limit of 2 |
| Python self-test, green | `python3 -I tools/rigyard/ry-01/trace/selftest.py` | 01a2c045-5165-70d9-a3f7-78c684c07eb3 | 54 checks OK: pinned workload and fixture digests, sim twice identical (zero tolerance), replay twice per phase with the same counts, negative control, prefix mode |
| Rust trace, red | `cargo test --locked -p busfactory-depot --test trace_853 -- --nocapture --test-threads=1` | 01a2c04a-deab-77e6-a607-971edf55cb83 | 4 passed, golden test failed: golden file missing |
| Rust trace, green | same | 01a2c050-aa68-71ab-b3d4-cd2da26bfbdd | 5 passed: each phase run twice with the same ledger, golden equal |

### What the Rust trace counts

All values are in ticks of the fake clock (1 tick = 1 s of fake time). Each phase was run twice and the two ledgers were equal. Admitted, refused and finished are summed over the 20 clients.

| Phase | Slots | Ticks | Max running | Starts over the limit in force | Admitted / refused / finished | Max wait small / large |
|---|---|---|---|---|---|---|
| two_slots | 2 | 191 | 2 | 0 | 60 / 0 / 60 | 61 / 60 |
| one_slot | 1 | 373 | 1 | 0 | 60 / 0 / 60 | 131 / 124 |
| reduce | 2 then 1 at tick 23 | 349 | 2 | 1 | 60 / 0 / 60 | 131 / 124 |
| two_slots (fleet cap 12) | 2 | 190 | 2 | 0 | 60 / 695 / 60 | 33 / 33 |

The full ledger (start order, running per tick, per client counts, fleet ledger at rest) is in `trace-ledger.json`.

### Findings (TESTED unless marked)

- For two slots and one slot, the `fifo` simulator's start order and start ticks equal the real coordinator's, job for job (compared on the golden ledger). So the simulator is a faithful model of Depot's placement for these phases. The `project-fair` policy is a simulator-only option: Depot's dispatch sorts by priority and submission order (INSPECTED, coordinator.rs near line 4318) and has no project fairness, which the equal waits of both projects reflect.
- Lowering from two slots to one is not enforced as a limit in Depot. Slots are the sum of the buses, so I drained the second bus; the first bus then took a new job while the drained bus was still running one, giving 1 start over the lowered limit (tick 23 against the simulator's tick 24). Gate L asks for "stop new starts until the lower limit permits them": Depot does not do this, so RY-05 and RY-08 need a host-wide limit counter. The golden ledger pins this count at 1.
- The fleet cap (`fleet.max_accepted_passengers` = 12) refuses submissions with `QuotaExceeded`; 20 clients retrying each tick give 695 refusals in the capped run, and every job still ran exactly once (`creates` = 60).
- At rest every bus shows 0 reserved CPU and memory and the queue is empty in all four runs (ledger values).

### Not run, by decision: line B1

The timed numbers (queue wait, edit-to-valid-result, peak RAM, OOM counters, concurrent child processes, latency of an unrelated shell, and the tolerance between two timed runs) are the EPIC's last phase. The script is written and UNRUN: `replay.py run --timed --fixtures <dir>` adds monotonic timestamps to every event, runs `cargo test --offline --workspace` on a private copy of the small or large fixture per client instead of the synthetic hold, samples the latency of a spawned `true` every 50 ms, and prints these numbers: p50 and p95 queue wait per project, p50 and p95 edit-to-valid-result per client, maximum job RSS, the probe's p50, p95 and max, the `memory.events` counters before and after, and the highest number of admitted and live jobs. Proposed command for B1, one at a time, on the bench bus: 

`busfactory depot run --project busfactory --profile build --require bench --platform arm64 --timeout 90m --cache-key ry01-b1 -- sh -c 'python3 -I tools/rigyard/ry-01/trace/gen_fixtures.py /tmp/ry01-fx && python3 -I tools/rigyard/ry-01/trace/replay.py run --workload tools/rigyard/ry-01/trace/workload.json --phase two_slots --launcher counter --timed --fixtures /tmp/ry01-fx --out /tmp/ry01-out'`

Repeat for `one_slot` and `reduce`. UNKNOWN until B1: whether two timed runs agree, and how the 20 private copies of the fixtures sit in the bus's memory.

## Dependencies this unblocks

RY-04 (#856) reads the map and the vocabulary column (passenger to job, trip to attempt, bus to host). RY-16 (#868) reads the map and the RY-17 flags.
