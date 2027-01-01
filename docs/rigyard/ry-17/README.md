# RY-17: Swarm retirement, the decision and what it rests on

Part of #852, sub-issue #869. The decision is **defer**, recorded on #869, gate S is **UNPROVEN**, and nothing was removed. The record is [decision.md](decision.md).

Pins: Depot main `a773aaf17ece85e9f49323e526e1b73f50576d1f`, Offrig v0.11.3 `37fc3e4`, Wave Factory `709816c`. The Rigyard crates do not exist at the Depot pin, so I read them at the base of this branch, main `e52deb1e0456de38cd324c68a4cb2be01e01d111`. Evidence kinds are kept apart: INSPECTED (read in source), TESTED (run through the depot, job id given), PROPOSED, UNKNOWN. No Offrig binary was run for this ticket.

## Files

| What | Where |
|---|---|
| Parity per workflow, with verdict, evidence, decision, votes, two alternatives and the blocker | [parity.csv](parity.csv) (28 rows) |
| The decision, the defects, the alternatives, the disagreements, the blockers, gate S | [decision.md](decision.md) |
| Instructions for people on the Depot today | [migration.md](migration.md) |
| Retirement runbook and rollback | [runbook.md](runbook.md), steps in [runbook-steps.csv](runbook-steps.csv) |
| The jobs of earlier tickets run again for the PASS rows | [reruns.csv](reruns.csv) |
| The rehearsal and the table checks | `crates/busfactory-depot/tests/retire_869.rs` |
| The migration page run as written | `crates/busfactory-rigyard-cli/tests/migration_869.rs` |
| Depot logs | [evidence/](evidence/) |

## TESTED

One command, from the worktree:

```
busfactory depot run --project busfactory --profile unit-test --timeout 90m --queue-timeout 24h --cache-key ry17 -- sh -c 'cargo test --locked -p busfactory-depot --test retire_869 -- --nocapture --test-threads=1; a=$?; cargo build --locked -p busfactory-rigyard-launch && cargo test --locked -p busfactory-rigyard-cli --test migration_869 -- --nocapture --test-threads=1; b=$?; echo "EXITS depot=$a cli=$b"; exit $((a+b))'
```

| Run | Depot job | Result |
|---|---|---|
| Red, tests only, the documents not written yet (commit 68708d4f) | 01a2c356-f849-7477-a37e-9234ac938edd | 8 tests, 1 passed, 7 failed, each on a missing file of this folder. The twelve steps of the rehearsal already ran to the end before the step list was looked for. |
| Green (commit e98d70c1) | 01a2c35b-e028-7530-a7ef-958f44b8b743 | 8 tests, 8 passed (5 in retire_869, 3 in migration_869) |
| Final head (one helper of the test moved into its only caller, this file added) | 01a2c360-ace1-7503-80c8-6d68a52905e8 | 8 tests, 8 passed, on commit e46cbed7 |

The one test that passed in the red run, `a_retirement_given_up_after_the_drain_needs_no_restart_869`, reads no document. It pins behaviour the Depot already has, so it was never going to be red.

### What the rehearsal did

A config file written into a scratch folder and loaded with `DepotConfig::load`, two buses of 4 CPUs on the fake backend, and a journal filled through the coordinator: one passenger succeeded, one failed with exit 3, two riding, one queued. Then, from the green log:

```
STEP R1 ok: trips by state {"failed": 1, "queued": 1, "running": 2, "succeeded": 1}
STEP R2 ok: 2 passengers still riding, 2 queued, nothing new started
STEP R3 ok: trips by state {"cancelled": 2, "failed": 1, "succeeded": 3}, none live
STEP R4 ok: coordinator stopped, journal sha256 89a2318c76452be80e1d743f163f3dd96623b2b05604aa06985c6b5501238362
STEP R5 ok: copy at <scratch>/archive/journal.sqlite has the same sha256
STEP R6 ok: 6 passengers in, 6 jobs out, receipts {"cancelled": 2, "command_failed": 1, "succeeded": 3}, 0 held, 0 refused, left behind {"audit": 9, "buses": 2, "cache_destroyed": 0, "cache_forgotten_buses": 0, "cache_key_buses": 0, "cache_keys": 0, "cooling": 0, "events": 26, "logs": 0, "luggage": 0, "roster": 2}
STEP R7 ok: the Depot journal, its copy and the config file have the hashes they had
STEP B1 ok: coordinator opened the journal again, version 100
STEP B2 ok: all 6 passengers read back in the state they were left in
STEP B3 ok: both buses are back in placement
STEP B4 ok: a new passenger started on a bus and succeeded
STEP B5 ok: a second import took the 1 new passenger and skipped the 6 it had
```

## What is checked by a test, and what is not

- The parity table: every row has a verdict of PASS, FAIL or UNPROVEN, a decision of retire, defer or keep that is the largest of ten votes, two alternatives, evidence, and every path it names exists. A PASS without a depot job id fails the test. Every action of `busfactory depot` and every flag of `busfactory depot run`, read from the real argument parser, has to be named by a row, so a new command cannot stay outside the table.
- The decision file: one line with the decision, one with gate S, and the three sections the issue asks for.
- The migration page: all 30 Depot actions are named, every Rigyard word answers `--help`, every dropped word ends with exit 220, and the three command blocks run as written.
- Since the second reading: a PASS row has to name a job in [reruns.csv](reruns.csv) that ran again for this record with no failure, and decision.md has to carry the parity count, the count of rows by decision (both computed from the table), the vote of the ten seats and the line that the decision is recorded on #869.
- Not checked by any test: that the verdicts are right. They are my reading of the evidence each row links.

### Second reading: the earlier tickets run again

The first version said PASS on eight rows from jobs of RY-04, RY-05 and RY-13 that nobody had run again. I ran them again through the depot, one job per ticket, on main `8995fb0a` plus the commits of this change (which touch one test file and this folder only).

| Ticket | Depot job | Result | Rows |
|---|---|---|---|
| RY-04 (journal crate and the Depot import) | 01a2c44e-25e1-7737-af08-f0af46bbe1ef | 38 passed, 0 failed, 3 ignored. The same job ran the new checks of `retire_869` red: 2 failed, on the missing reruns.csv and the missing count lines | W26 |
| RY-13 (`cli_865`, `exit_865`, `mcp_865`, `route_865`, `tui_865`) | 01a2c458-85c3-74a5-a601-f5f7a4f3d3e1 | 64 passed, 0 failed | W01, W02, W04, W23, W24, W25 |
| RY-05 (`ledger_857`, `props_857`, `sim_857`, `fairness_857`, `reasons_857`, `procs_857`) | 01a2c45c-37ab-767f-9d13-15588e95638f | 68 passed, 0 failed | W04, W05, and the tested halves of W09, W10, W11 |

Then the checks of this folder, same command as above: job 01a2c45f-fba2-7604-a445-903516af5d85, 8 tests, 8 passed (5 in retire_869 with all twelve steps of the rehearsal, 3 in migration_869), on commit 42d7d9b2. The commit after it only adds its log and this sentence.

No row changed its verdict: 8 PASS, 13 FAIL, 7 UNPROVEN. All three ran on one arm64 passenger. Not run again: the RY-10 trust tests (cited only by rows that are UNPROVEN anyway), the RY-14 passenger, the RY-08 dump and the Depot's own tests. I read the INSPECTED claims of the FAIL rows again at `8995fb0a` (no disk field in the admission model, `gpus: 0` and `image_alias: None` in the CLI's jobs.rs, no profile, env or platform flag, the import only as a library call) and they hold.

## Acceptance

| Line | Verdict | Evidence |
|---|---|---|
| A parity table with PASS, FAIL or UNPROVEN per retained workflow and the evidence link | PASS | [parity.csv](parity.csv), checked by job 01a2c35b-e028-7530-a7ef-958f44b8b743 and, with the rerun rule, by 01a2c45f-fba2-7604-a445-903516af5d85. Every PASS row has a rerun job in [reruns.csv](reruns.csv). The scope asked for evidence from RY-15: its functional pilot recorded the remote half UNPROVEN, so the rows that lean on it (W08, W09, W13, W28) are UNPROVEN and say so. |
| Migration instructions in the repository docs and a recorded rehearsal of them, of the retirement runbook and of the rollback | PASS for a fixture fleet | [migration.md](migration.md), [runbook.md](runbook.md), job 01a2c35b-e028-7530-a7ef-958f44b8b743, log in [evidence/](evidence/). UNPROVEN beyond the fixtures: everything Docker does on a real Swarm, and a journal of the live fleet (listed in the runbook under "Not rehearsed"). |
| The decision is recorded: retire, defer or keep, with the evidence, two alternatives and the remaining blockers | PASS | [decision.md](decision.md): defer, recorded on #869. Ten seats on the whole question voted 1 retire, 8 defer, 1 keep. Of the 28 rows, 21 ended on defer, 5 on retire, 2 on keep. Two alternatives, eight blockers. |
| Gate S is recorded as PASS, FAIL or UNPROVEN | PASS, and the record is UNPROVEN | [decision.md](decision.md). S cannot pass without the functional line of F (RY-15 recorded it UNPROVEN) and parity (8 of 28). |

## What I found on the way

Folded in here, no new issues.

**There is no `rigyard journal import` command.**

- What was expected: RY-16's plan names `rigyard journal import <copy>` as the way history moves.
- What actually happened: the import exists as `Journal::import_depot` behind the `depot-import` feature of the journal crate and is only reachable from tests. The `rigyard` binary has no such word.
- Proposed solution: add the command with the S3 stage of RY-16, with the test that hashes the source before and after. It is blocker 4 of the decision.
- Alternatives: a small separate binary for the one-time import, or leave the history in the Depot journal and build a read-only viewer.

**The Depot cannot refuse new submissions.**

- What was expected: a retirement starts by closing the door.
- What actually happened: draining every bus keeps new passengers queued, it does not refuse them. A client that submits after the settle step leaves a queued passenger in the journal that the import turns into a job with no attempt.
- Proposed solution: the runbook cancels queued work by hand at R3 and says who has to submit again. A refuse switch (for example `fleet.max_accepted_passengers = 0` through a reload) would be the clean way and was not tried here.
- Alternatives: stop the coordinator first and accept that riding passengers end as unknown, which the import then holds. Worse, so the runbook does not do it.

**RY-01's answer for issue 823 does not survive a deferral.**

- What was expected: "retires with Swarm" closes the defect.
- What actually happened: Swarm stays, so the leak stays.
- Proposed solution: fix it in the Swarm backend. Written into the defect table of the decision.
- Alternatives: live with it and clean by hand until the day Swarm goes.

## WRAPPER-CHECK

New items in `retire_869.rs`: `docs` (reuse, 4 callers), `rows` (reuse, 3 callers, and it converts CSV text to rows), `sha256` (reuse, 8 calls), `Yard` (grouping: folder, clock, backend, coordinator and the step list travel together through both tests) with `build`, `config_file`, `journal`, `start`, `depot`, `submit`, `state`, `tick`, `end`, `stand`, `trips`, `copy_journal`, `step` (each has 2 or more callers), `Loaded` (grouping, the ids of one load) and `loaded` (reuse, 2 tests), `BUSES` (reuse, 2 loops). In `migration_869.rs`: `docs` (reuse), `depot_cli_map` (conversion, CSV to tuples), `rehearsed` (reuse, 3 callers). No production code changed.

## What this unblocks

Nothing waits on RY-17 in the dependency table. It feeds gate S in the EPIC body and B6, which reads this record again against the timed numbers.
