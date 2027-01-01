# RY-09 evidence

Kinds are kept apart: INSPECTED (read in source at a pin), TESTED (I ran it, with the command and a depot job id), PROPOSED (my design, not yet shown against a real worker), UNKNOWN. Pins: Depot main a773aaf17ece85e9f49323e526e1b73f50576d1f, Offrig v0.11.3 37fc3e412b4085fe1c1d673aaec9d5f329b06637.

## Jobs

| job | what | result |
|---|---|---|
| 01a2c0a7-3d28-7492-99d7-ec2f5c082847 | red run: stubs and the new tests, `cargo test -p busfactory-rigyard-offrig --locked --no-fail-fast` | 17 passed, 88 failed, as intended |
| 01a2c0c1-d5e9-71d3-a378-e6b526b071e8 | final run, same command plus `-- --nocapture --test-threads=4`, at commit abc21422 | 109 passed, 0 failed, no warnings (experiments 25, guard 27, lifecycle 28, paths 7, store 22) |
| 01a2c0b0-1ac3-7262-bf13-ec321ea14e2b | rung 2, `bash docs/rigyard/ry-09/scripts/rung2.sh`, profile build | cases A to G, see `experiments-rung2.md` |

Two earlier green runs (01a2c0ad-0d68-740c-8a05-f94a1cbb70d6 with 105 tests, 01a2c0bb-1df8-7467-b068-8e13a3eb7d6e with 109 tests and one unused import warning) are superseded by the final run. Logs are in `evidence/`.

## Rungs

- Rung 1, two ended real rig: not run. The depot cannot host it (#879, #882, #874). UNPROVEN.
- Rung 2, real client plus real `offrigd` in one passenger (`offrig _loopback`), built from source at the pin with telemetry off. TESTED, but no SSH, no network, no container, and the Rigyard wrapper is not in the loop (the guard refuses `_loopback`).
- Rung 3, my code against a fake far end I wrote. TESTED. It proves my state machine, guard, store and wrapper, and nothing about what Offrig does.

I did not rely on Offrig's write-back after a non-zero exit (the upstream test is flaky, see #885).

## Per acceptance line

| line | verdict | rung | evidence |
|---|---|---|---|
| 1 five injected failures, classified | UNPROVEN | 3 for all five, 2 for four of them | `experiments.csv` (21 rows, job 01a2c0c1-d5e9-71d3-a378-e6b526b071e8); rung 2 cases A to G (job 01a2c0b0-1ac3-7262-bf13-ec321ea14e2b). A real partition was not produced: case E froze the worker for 4 s, which is not a partition. The line asks for a real worker, so it stays UNPROVEN. |
| 2 unknown stays quarantined, no second attempt | PASS | 3 | every row ending unknown says `yes` and `refused prior_unknown`. Not driven through a real worker. |
| 3 replay refused | PASS | 3 | store tests (`unknown_attempt`, `attempt_closed`, `stale_generation`, `already_started`) and R1, where a second wrapper exits 65 and starts no client |
| 4 no duplicate token | UNPROVEN | 3 clean, 2 clean without Rigyard | `tokens` is at most 1 in every row; the control test makes the detector see 2 when a naive retry runs. Rung 2 left 3 distinct tokens in 3 lines. No Rigyard code ran against a real worker, so I do not mark it PASS. |
| 5 rejected paths and courtesy note | PASS | 3, INSPECTED | `rejected-paths.csv` (25 rows), `paths_861` compares it with the code; note written in `upstream-courtesy-note.md`, not sent |
| 6 kill at each phase leaves a row; status and kill by id work without Offrig | PASS | 3 | client killed at five phases, wrapper killed at five phases, Rigyard restart, everything dead, all in `experiments.csv` |

Because lines 1 and 4 are UNPROVEN the PR says Ref #861, not Closes.

## Findings

### What was expected
That a worker that loses its client leaves a clean answer, and that stopping a command by signal is enough to cancel it.

### What actually happened
- Rung 2 case F: with the worker SIGKILLed the client exits 125, the marked command was still there right after and gone 8 s later, and its token was written once. A worker death can outlive the client, so "client exit 125" must stay unknown.
- Rung 2 case D: a command ignoring SIGTERM did not stay behind on this worker; the stop-ignored case in rung 3 (E5) is a worst case I injected, not something I reproduced.
- Rung 2 case G: SIGTERM to the client with a command that winds down for 3 s gave exit 143 and no token, so cancellation is not graceful.
- The guard refuses `_loopback` on purpose, so the wrapper cannot be tested against a real worker in the depot.
- The upstream write-back-after-non-zero-exit test is flaky (#885), so nothing here uses it.

### Proposed solution
Keep every unknown quarantined until a marker probe says gone (done, rung 3). Get the wrapper onto a real worker by giving the depot a two ended rig (#879, #882, #874), then re-run the five injections and move lines 1 and 4 to PASS or FAIL.

### Alternatives
Let the guard allow `_loopback` under a test only switch. I rejected it: it widens the argv the production wrapper accepts to prove something a two ended rig proves better.

## Not done

No benchmark and no timed measurement. Nothing was sent upstream. No UI, so the contrast rule is N/A.

## Settle order (review finding, 2026-12-29)

`Store::settle` used to move the handle to Finished and then write the receipt, in two writes. TESTED: `settle_order_861.rs` failed on that code (jobs 01a2c220-eb52-73fa-8127-aae35da15b5b and 01a2c221-5edb-7605-aff5-7cc68b2b8946): a kill at four of the five close points left Finished with no receipt, a polling reader saw Finished without a receipt in 150 of 150 runs, and the wrapper run repeated 24 times did in 24 of 24. `settle` now writes the receipt first, then moves the handle, and adopts an existing receipt when the attempt is already closed. TESTED green: the whole offrig crate, 113 passed, 0 failed, plus clippy --no-deps with -D warnings (job 01a2c222-3ec9-70d9-9089-fa02699256f6). The two files are still two files: this shrinks the crash window to "open handle, receipt present", which recovery repairs, it does not make the pair atomic.

## Rung 2 additions (2026-12-29)

New real-worker facts from RY-03's rung 2 tests (docs/rigyard/ry-03/RUNG-2.md, jobs 01a2c357-53e3-7604-be32-aad8a8debd4f and 01a2c368-dd11-75c9-bf8d-bd44c587ab9a), the real client library against a real `offrigd`:

- The client as its own process, killed with SIGKILL while the command runs: the command is gone within 6 s and does not reach its last line (the marker at its end was never written). Dropping the run future inside one process instead leaves the command running to the end. So only a wrapper process that owns the Offrig child can cancel, which is what this design has.
- Killed during write-back: nothing written back in any run, but 5 of 20 review reruns (01a2c3ae-59e5-76d7-839a-d3f45b50f357: 1 of 5, 01a2c3b3-4587-7229-a908-e062d0d5ab73: 4 of 15) left a hidden staging file `.offrig-writeback-stage.<pid>.<n>` in the client's worktree, so "no leftover" holds only for the first runs. The wrapper has to clean those up (or the attempt stays dirty) after a kill. This is one more "unknown outcome" shape for the table: the command finished, its results did not arrive.
- Write-back can drop a same-size edit made inside one timestamp tick of the sync, silently. An attempt that ends Finished must not mean "outputs arrived": the receipt compares output digests from the rig side.

No verdict in acceptance.csv changes. Lines 1 and 4 stay UNPROVEN: no network partition and no Rigyard wrapper in the loop with a real worker.
