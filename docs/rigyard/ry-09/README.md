# RY-09: Offrig lifecycle and recovery

Ref #861. Builds on RY-04 (#887). I read RY-03 (#885) and RY-01 (#883) from their branches and borrowed no files.

Offrig has no run id, no status or kill by id and no reattach, and a client that dies takes the remote command with it ([runner.rs](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/runner.rs#L2283-L2289), INSPECTED). So I keep my own handle: an attempt row, a wrapper process that owns the client, a marker the far end can be asked about, and quarantine when the answer is unknown.

## What is here

| file | what it is |
|---|---|
| `crates/busfactory-rigyard-offrig` | the guard, the state machine, the handle table, the `rigyard-wrap` wrapper and CLI (`status`, `kill`, `reconcile`, `recover`) |
| `state-machine.md` | the eight states, the events, the refusals, the classification |
| `rejected-paths.csv` | 25 paths I refuse (18 argv, 7 start), each with its test |
| `experiments.csv`, `experiments.md` | 21 rows from the fake far end (rung 3) |
| `experiments-rung2.md`, `scripts/rung2.sh` | a real client and a real worker in one passenger (rung 2) |
| `upstream-courtesy-note.md` | written for the Offrig maintainers, not sent, nothing waits on it |
| `EVIDENCE.md`, `acceptance.csv` | per acceptance line: PASS, FAIL or UNPROVEN, the rung and the job id |
| `evidence/` | the depot logs |

## Rungs

- Rung 1, a real two ended rig: cannot run in the depot (#879, #882, #874). UNPROVEN.
- Rung 2, a real client and a real `offrigd` through `offrig _loopback`: ran, but the Rigyard wrapper is not in that loop.
- Rung 3, my code against a fake far end I wrote: ran, proves my code and nothing about Offrig.

UI: none, so the contrast rule is N/A.
