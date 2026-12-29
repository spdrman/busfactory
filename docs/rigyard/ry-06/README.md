# RY-06: bound local execution and nested processes

Pins: Depot main `a773aaf17ece85e9f49323e526e1b73f50576d1f`. Stacked on RY-05 (#891, branch `ry-05-admission-fairness`, which sits on RY-04 #887). Evidence kinds follow the EPIC: INSPECTED, TESTED (command and depot job id), PROPOSED, UNKNOWN. Everything here is a count, an order or a state. Nothing was timed, nothing ran on MERCURY.

## What is in the PR

| What | Where |
|---|---|
| New crate and binary `rigyard-launch` | `crates/busfactory-rigyard-launch/` |
| Depot logs: probe, red run, green runs, a failing run, a mutation run | [evidence/](evidence/) |

The binary is Linux only (the crate compiles to a stub elsewhere). It is only used for a job the ledger admitted: `rigyard-launch run --job J --attempt A --reservation R --cpus-nano N --memory-bytes M [--ledger FILE --now TICK] [--min-level hard|reduced|none] --report FILE -- cmd args`. Without `--ledger` it runs unmanaged and releases nothing, so RY-07 and RY-13 must always pass it (UNPROVEN until they do). Rollback: do not call it, nothing else reads its state, the allocation is transient.

## How it works

* A thin client starts a supervisor (own process group) and forwards TERM, INT and HUP. The client holds the write end of a pipe that is the supervisor's stdin, so when the client dies by any means (SIGKILL included) the supervisor sees the hang up and kills the tree.
* The supervisor is a child subreaper (`PR_SET_CHILD_SUBREAPER`). A double forked daemon is reparented to it, so walking the process table by parent from the supervisor finds every descendant, whatever its process group or session. To stop a tree it signals SIGSTOP to all (repeated until no new one shows), then SIGKILL until the table is empty, reaping zombies as it goes.
* The command is started through the same binary (`enter`): it arms the parent-death signal, moves itself into the cgroup (hard level only) and opens the jobserver on descriptors 3 and 4, then `exec`s. Nothing in the crate is unsafe (`#![forbid(unsafe_code)]`).
* The ledger reservation is checked first (the job must be `Admitted` and the reservation id must be the job's), and released only when the tree is proven gone (`leftover == 0`). A queued, unknown, released or forged reservation is refused and the command never starts.
* Protection levels, by what the kernel lets the supervisor write, not by whether systemd exists (the report records `systemd` as a fact):

| Level | What it is | When |
|---|---|---|
| hard | a cgroup v2 leaf `rigyard-<job>-<attempt>` under the supervisor's own cgroup with `memory.max`, `memory.swap.max=0`, `memory.oom.group=1`, `cpu.max`, `pids.max`, read back from the files; `memory.events` before and after names the job in the report | the mount is cgroup v2, cpu, memory and pids are available, the leaf can be made and the limits written |
| reduced | process accounting from `/proc`, soft limits: the tree is killed when its resident memory exceeds the allocation or its process count exceeds `pids_max` (sampled, so a fast fork bomb is not stopped, only the hard level does that) | no writable cgroup, but a process table |
| none | no process table: only the root and its group are signalled | nothing else |

A job that asks for more (`--min-level hard` on a reduced host) is refused before anything starts, with the reasons and the way out, exit 71 and a report.

* Fan-out: `CARGO_BUILD_JOBS`, `RUST_TEST_THREADS`, `NEXTEST_TEST_THREADS`, `CMAKE_BUILD_PARALLEL_LEVEL` are set from the allocation (whole CPUs rounded down, at least 1); a lower explicit value wins, a higher or unreadable one is cut. `-j`, `--jobs`, `--build-jobs`, `--test-threads` on the command line are cut the same way (`-j` only for cargo, nextest, make and ninja). A jobserver (`MAKEFLAGS`, `CARGO_MAKEFLAGS` with `--jobserver-auth=3,4`) holds one token less than the lowest explicit build setting. I use descriptors and not `fifo:` because GNU make before 4.4 dies on the fifo form.
* A sampler records the peak process count per name, threads, resident memory and every non loopback or loopback connection of the tree (from `/proc/<pid>/fd` and `/proc/net`).

## Acceptance

| # | Line | Result | Rung and evidence |
|---|---|---|---|
| 1 | On Linux with no Offrig and no container engine in reach, without the network (the run checks that it opened no connection), a job runs and finishes under a stated limit | PASS (reduced level) | Plain depot passenger: no Offrig, no container engine (probe job 01a2c0d5-0069-771c-b9a1-1624904d9e56). `a_job_finishes_under_a_stated_limit_without_touching_the_network_858`, and the cargo builds in `cargo_858.rs`, report `connections: 0`. Caveat: the check is a sample of the open sockets of the tree every 10 ms, so a connection shorter than a sample is not seen. A positive control (`a_connection_opened_by_the_job_is_reported_858`) shows loopback connections are seen. The launcher itself touches no network (its supervisor is in the sampled set). At the hard level the same code runs, UNPROVEN here. Job 01a2c0f0-7162-743c-adbb-5c55eb00d588 |
| 2 | Child-process concurrency, sampled during the run, never exceeds the allocation for cargo jobs, test threads and nextest | UNPROVEN as a whole: the cargo peaks pass only with the one extra compiler the test allows and nextest never ran. The test thread part is PASS (TESTED): it failed twice on the whole stack in the review (max 22 tests at once with 2 CPUs, jobs 01a2c1cb-4ffa-7374-bd0b-784e67873a78 and 01a2c1ea-a4f8-71b1-86f6-5debe54d8808) and passed alone (job 01a2c1fc-d8bf-737f-8503-ed41001a026e). The "22" was the fixture, not the bound: it wrote each counter line with `writeln!` on an unbuffered file, which is two write calls, so two test threads finishing together glued their lines into "22" and an empty line (the fixture has 16 tests, so 22 running at once is impossible). Red: job 01a2c225-c01b-73e3-a332-a145640d1a9a, `concurrent_counter_appends_never_merge_lines_858` fails with `["22", "", "22", "", "22"]` in 3 of 3 runs. Green after one `write_all`: job 01a2c226-86c1-751b-8c8a-d1179c4a06bf, the new test 5 of 5, the thread bound test 7 of 7, the whole file 12 passed. The failing stack runs did not keep the counter file, so that "22" was the glued line is INFERRED from the reproduction, not read from those runs | Real cargo, 12 tiny crates with 400 ms build scripts: with 2 CPUs the peaks are 2 rustc and 2 build scripts; with 12 CPUs 12 and 12 (the control, so the sampler does see a fan-out). Test threads (16 tests that rendezvous): the highest number running at once inside the test binary is at most 2 with 2 CPUs and at least 4 with 8; children of the tests (`sleep`) peak at 2; doctests stay at 2 rustc. A custom runner (`target.<triple>.runner`) is inside the bound too. A make build peaks at 2 `sleep` with 2 CPUs and at least 4 with 8. **Caveat, named:** cargo showed one more compiler than its job count for a moment: 2 `rustc` at `CARGO_BUILD_JOBS=1` (job 01a2c0f0, once) and 3 `rustc` at `-j 2` (job 01a2c0ed-53fc-755c-a6a0-43e757dfbf78, in 1 of 218 samples, log in evidence/), and 3 `cc` at 2 jobs once. I do not know the cause (UNKNOWN; my guess is the next unit starting while the previous process is still exiting). The tests therefore allow the allocation plus one for build processes and are exact for test threads. Only the hard level (cpu quota and pids.max) would make it a hard bound, and that is UNPROVEN here. **nextest:** `cargo-nextest` is not installed in the passenger, so the line is UNPROVEN: only the argument and variable handling is tested (`--test-threads`, `-j`, `NEXTEST_TEST_THREADS`). The test prints `UNPROVEN nextest` |
| 3 | A jobserver-aware tool and an explicit parallelism setting are both honoured (lower value wins) | PASS for the pure tests and the jobserver token counts; real cargo with one job showed 2 rustc for a moment, so that half is UNPROVEN | Pure tests for every spelling (19 in `bounds_858.rs`), the jobserver token count seen from inside the command (`tokens=0,1,3` for 1, 2, 4 CPUs, and `tokens=0` with 4 CPUs and `CARGO_BUILD_JOBS=1`), and real cargo with 4 CPUs and `CARGO_BUILD_JOBS=1` or `--jobs=1` (1 build script, and 1 rustc plus the one extra the test allows: job 01a2c0f0 logged 2), 2 CPUs and `CARGO_BUILD_JOBS=16` or `-j 16` (2). A first run showed that the inherited jobserver beat `CARGO_BUILD_JOBS=1` (4 rustc at once, job 01a2c0e4-617f-772d-b676-207fe3846a13), which is why the pool is the lowest explicit setting now |
| 4 | With cgroups, exceeding memory kills only the allocation and the OOM counter names the job. PASS only from a passenger with a writable cgroup v2 subtree | UNPROVEN | The probe passenger has a read-only cgroup v2 mount (`ro`, mkdir gives `Read-only file system`), uid 10001, no user namespaces (#882). `hard_858.rs` has the real tests (hog killed by the kernel, counter names the job, a neighbour allocation unharmed, a fork storm stopped at `pids.max`) and they print `UNPROVEN ...` here (3 lines in the log, plus 1 for nextest). TESTED on a fake tree (`cgroup_858.rs`, 15 tests): the files written and their values, the controllers enabled, the leaf placed under the process's own cgroup, every fallback reason, the events counters per allocation, kill by `cgroup.kill` and by listing the processes. What the kernel does with those files is not tested. Set `RIGYARD_REQUIRE_HARD=1` in a passenger with a writable tree and those 3 tests fail instead of printing UNPROVEN |
| 5 | Without systemd, the run proceeds at the reduced level, says so, and a job requiring a hard limit is refused | PASS | The passenger has no `/run/systemd` (probe). The run prints `protection: reduced (...)` and the report holds the level and the reasons. `a_job_that_needs_a_hard_limit_is_refused_on_a_reduced_host_and_never_starts_858`: exit 71, the reason names hard, reduced, the cgroup and `--min-level reduced`, a marker the command would write is absent, 0 samples, 0 left over. The none level (no process table) is refused and allowed the same way |
| 6 | Killing the launcher leaves no orphan descendants | PASS at the reduced level, UNPROVEN at the hard level | `killing_the_launcher_leaves_no_descendant_alive_858`: the client is killed with SIGKILL with a tree of 2 plain children and a double forked daemon (own process group), every recorded pid is gone and the report says `client_gone`, left over 0. The same with a ledger releases the reservation afterwards. A mutation that turns the subreaper off fails 3 tests (double fork, killed launcher, killed launcher with ledger), job 01a2c0eb-3266-7576-b298-9b479d9543ba. **Not covered, named:** SIGKILL of the *supervisor* itself. The root command has a parent-death signal and dies, but its descendants are orphaned to init and the cgroup (hard level) stays until someone runs `cgroup.kill`. Reaping stale allocations is for RY-08 |

Gate L: this feeds the child-process concurrency, reduced protection and refusal lines. The hard-limit lines stay **UNPROVEN** until #882 gives a passenger with a writable cgroup v2 subtree, and the gate itself stays UNPROVEN: RY-07, RY-08, RY-13 and RY-14 are not done.

## Tests (job 01a2c0f0-7162-743c-adbb-5c55eb00d588: 85 passed, 0 failed)

| File | Tests | What it covers |
|---|---|---|
| `bounds_858.rs` | 19 | derivation, environment and command line cutting, pool size, jobserver tokens and removal |
| `cgroup_858.rs` | 15 | the cgroup file protocol on a fake tree, fallbacks, events, kill |
| `tree_858.rs` | 5 | process tree reader (odd names, zombies, peaks) |
| `net_858.rs` | 4 | connection check (tcp, udp, listener, unix) |
| `launcher_858.rs` | 28 | the binary: exit codes, environment, refusals, double fork, killed launcher, signals and grace, soft limits, ledger |
| `cargo_858.rs` | 12 | real cargo, doctests, custom runner, make, sccache, nextest (UNPROVEN) |
| `hard_858.rs` | 3 | the real cgroup tests (UNPROVEN here) |

Command (from the worktree): `busfactory depot run --project busfactory --profile unit-test --timeout 90m --cache-key ry06 -- cargo test --locked -p busfactory-rigyard-launch --no-fail-fast -- --nocapture --test-threads=1`. The red run is job 01a2c0e1-3dc1-76ef-894c-20589279d205 (7 targets failed, on stubs). The tests were reformatted with rustfmt after that run (the repo hook demands it), no content change. The first green run (01a2c0e4, 2 failures) led to two fixes and the test changes after it: the pool size, and a wrong test assumption (that every recorded pid is still alive when the launcher is killed). The third green run was clean, then I added the EVIDENCE print lines and the one compiler of slack, which failed job 01a2c0ed once before the slack. sccache: a server started inside the allocation is counted and killed at the end (found as a straggler); a server started before the launcher compiles outside it (TESTED, a named gap): the launcher cannot bound it.

Peaks of the final run (counts per name at the busiest sample, from the log): 2 CPUs build: rustc 2, build script 2, cc 2; 12 CPUs: rustc 12, build script 12, cc 11; test run with 2 CPUs: rustc 2, sleep 2; with 8 CPUs: sleep 8, rustc 6; a job with 5 children: sleep 5, 6 processes.

## Not proven

* The workspace guard `every_crate_forbids_unsafe_code`: job 01a2c0f2-3abf-7255-9d43-22a9bd085bb0 did run and failed, because the guard expected one root file per crate and this crate has two. The relaxed guard (every root it finds must forbid unsafe code, each crate needs one) is on this branch now, and it passed on the whole stack in review job 01a2c1ea-a4f8-71b1-86f6-5debe54d8808. INSPECTED only: `#![forbid(unsafe_code)]` is the first line of `src/lib.rs` and `src/main.rs`, and the crate builds with it in every green run. Run `cargo test --locked -p busfactory-testkit --test workspace` once the coordinator is back.

* UNPROVEN: everything the kernel does with a cgroup (limits, OOM counter, `cgroup.kill`, removal of the leaf, the busy retry when the parent has processes). The code path for a parent cgroup that has processes (it moves the supervisor into a sibling) has no test at all.
* UNPROVEN: nextest.
* UNKNOWN: why cargo shows one extra compiler for a moment (above).
* Gaps by design: a shell string (`sh -c "cargo build -j 64"`) is not parsed, so a flag inside it beats the environment; tools with their own server (sccache started before, gradle, bazel) run outside the allocation; the reduced soft limits are sampled; `pids_max` counts processes at the reduced level and threads at the hard level; the command gets an empty stdin.
* The tick for the ledger (`--now`) is the caller's. Where it comes from is for RY-08.

## What this unblocks

RY-07 (#859) can start commands through `rigyard-launch` after `Ledger::admit`. RY-13 (#865) can show the level and the refusal reason. Both need the `Admitted` and the request the caller already holds.

## WRAPPER-CHECK

* `LaunchSpec`: contract (JSON between client and supervisor) and grouping. `jobs`, `pids_limit`, `name`: reuse (2+ callers each: bounds and report, cgroup and supervisor, cgroup and jobserver).
* `Level`, `Ending`, `Peaks`, `Oom`, `Report`: contract, the report is the evidence format. `Peaks::observe`: grouping.
* `Host`: grouping (mount and proc dir vary together, tests point it at a fake tree). `Detection`, `Events`, `Cgroup`: grouping and contract. `detect`: conversion (what the host gives to a level).
* `bound_env`, `bound_args`, `pool_size`: conversion; `cut` and `is_build_tool`: reuse (2+ callers). `Jobserver`: invariant (the fifo is created and removed by one owner).
* `Proc`, `descendants`: conversion (`/proc` to a typed tree), reuse (supervisor and tests). `connections`: conversion. `stop_all`, `live`, `reap`: reuse (3 or more callers). `code_of`: conversion. The reservation check, the default `Report` and the job run sit inside `supervise`, and every const sits inside the one fn that reads it (`bound_env`, `is_build_tool`, `Cgroup::create`, `stop_all`, `supervise`, `LaunchSpec::jobs`, `LaunchSpec::pids_limit`), because each had one caller.
* `enter`, `supervise`, `client::run`: the three subcommands of one binary, contract.
* Test helpers live under `tests/`.
