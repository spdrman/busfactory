# RY-15 integrated fleet pilot (functional part)

Ref spdrman/busfactory#867. I wrote the protocol first (commit 9a572a2b, before any harness or run), then the analyzer, then the pilot targets, then ran them through the depot. Nothing here was timed.

## Acceptance lines

| line | verdict | evidence |
|---|---|---|
| 1. protocol, thresholds, repetitions committed before the first run, report checked against them | PASS | protocol.md and protocol.csv in 9a572a2b, the first commit of the branch; the first run log is added in d977fe9d. report.py reads protocol.csv and prints its sha256 (fb38c531...) in every part. Analyzer self-test red 01a2c359-c8a0-768c-9cd1-20837a16c0af, green 01a2c365-e514-70d1-a4db-ef9cea782bfd (48 checks) |
| 2. every count in the report, timed metrics listed under B3 to B5 as UNPROVEN | PASS for the counts, UNPROVEN for the timed metrics | results/report.md, runs.csv, summary.csv, verdicts.csv from depot job 01a2c3b0-79f1-70d5-8bd6-71caf7b1a856 over the logs of 01a2c39d-6ad6-76c6-bb9f-8185ad735b7b (rust part) and 01a2c3ac-1c4d-7405-81b7-58cf1dda5e57 (wf part). T01 to T12 are UNPROVEN in verdicts.csv |
| 3. same inputs compared across arms | PASS for the arms that run here, UNPROVEN for a real Offrig worker | five arms on the RY-01 workload (20 clients, 60 jobs): native-wf, local-rigyard, offrig-standalone, rigyard-offrig, legacy-depot (read from the RY-01 golden ledger). The far end of both Offrig arms is the rung 3 fake, so the real-worker half is UNPROVEN (busfactory #879, #882) |
| 4. zero duplicates, leaks, false passes, unsafe fallbacks, else BLOCKED | PASS for the candidate arms | all F rows PASS, rollout "not blocked" in report.md. The reference arms are reported but never gate: offrig-standalone shows 290 starts over the limit and 315 canary leaks over 5 repetitions (that is the case Rigyard is there to fix), legacy-depot shows its own 1 start over the lowered limit in `reduce` |
| 5. functional line of gate F | UNPROVEN | local half PASS, remote half UNPROVEN, because no real Offrig worker could run on the depot |

## What ran

- Rust part, depot job 01a2c39d-6ad6-76c6-bb9f-8185ad735b7b: offrig pilot 3 passed, verify gate samples 1 passed (13 samples: 1 holds, 12 rejected), trace_853 5 passed. Reds before it: 01a2c36e-933c-75ce-9b80-d8ceceae2c71 and 01a2c373-5032-70f6-87f5-da8ed85ac3e8 (logs in evidence/red-*).
- Wave Factory part, depot job 01a2c3ac-1c4d-7405-81b7-58cf1dda5e57: 1 passed, native and patched builds from the pin (sha256 of both binaries and both patches are printed at the top of the log).
- Controls fire: no admission gives 6 starts over a limit of 4, and a recheck that always holds lets 12 stale or invalid gate samples through.
- The earlier green runs (01a2c37b-e3dd-7086-b4d7-5821d9742866, 01a2c381-c92a-71ab-a34f-45acd2f6b34b) are kept as evidence/earlier-*; they ran before I added the rung row and the timed switch, so the report does not read them.

## Limits, said plainly

- Rung 3 only: the far end is the fake, not Offrig's real worker. Receipts in the gate samples cover the local target only, so Offrig-target receipts are not sampled.
- For the two Wave Factory arms the cpu and memory ledger values at rest are not measurable (the host probe is real), only slots and queue, so those cells say n/a.
- The pilot was one writer going through the ten seats of the panel, not an independent panel (protocol.md says so).
- Not run: clippy, and anything on a real worker.

## Found along the way

## What was expected
The fake Offrig example used by the RY-11 lab records one line per invocation, so 20 concurrent clients give a clean invocations.ndjson.

## What actually happened
It used writeln!, which can write a line in pieces, so concurrent clients interleaved them and the file did not parse (red run 01a2c373-5032-70f6-87f5-da8ed85ac3e8).

## Proposed solution
Format the line first and write it with one write_all call. Done in e32605c5 (crates/busfactory-rigyard-offrig/examples/argv_offrig.rs); single client behaviour is unchanged.

## Alternatives
Take a file lock around the write (heavier, and the fake should stay simple), or have each client write its own file and merge after (more moving parts for the same result).

## Timed lines (B3 to B5): UNPROVEN, not run

The TIME rows only print with RY15_TIMED set, and timed_report.py turns them into paired ratios with a seeded bootstrap (selftest green on made up numbers, job 01a2c38c-5595-76f6-b5c3-4b222603fd77, red before it 01a2c388-c220-76ea-8a7b-fc3116c553d7). timed.sh runs both parts with 10 repetitions and prints the verdicts for T01 to T12. T06 to T08 stay UNPROVEN even then, because the far end is a fake.

It needs a MERCURY turn. The command for the person scheduling it (the image has to carry the toolchain and the depot checkout, I did not pick one):

```
/Users/rom/workspace/bench-queue.sh dh ry15-pilot-867-timed <image> sh -c 'cd <checkout of this branch> && RY15_REPS=10 sh docs/rigyard/ry-15/timed.sh'
```

## Review

The report used to print "Rollout: not blocked" right above 290 overload starts and 315 leaks in standalone Offrig without saying why. report.py now names the arms that gate, the counts of the reference arms that don't, and the logs every PASS rests on (red check a70ab8a3 failed 2 checks in 01a2c3b6-51bd-7051-855a-f7a31479bb8a, fix cd0e0440 green in 01a2c3b6-914e-7529-9ff3-b1cbcae2f807, which also regenerated runs.csv, summary.csv and verdicts.csv byte for byte; report.md only gains those two lines).

## WRAPPER-CHECK

No new struct or newtype. New fns in crates/busfactory-rigyard-offrig/tests/pilot_867.rs: clients (reuse: three tests), repetitions (reuse: the two arm tests), emit (reuse: every metric row), sample and its Sampler (reuse: both arms and the control), score (reuse: both arms), standalone and rigyard_offrig (reuse: each is called from its test and the control). In the verify and compat targets the helpers have the same reuse reasons. Consts at file scope in the offrig target each have 2+ readers (WORKLOAD: clients and rigyard_offrig; TICK_MS, CANARY_NAME, CANARY_VALUE, RIGS: the three arm fns). In review I moved the one-caller consts of the compat target (WORKLOAD, CANARY_NAME, CANARY_VALUE into arm, REPETITIONS into the test) and of the verify target (REPETITIONS) into the fn that reads them (ec0565ad).

## UI

No UI in this change, so no contrast figures.
