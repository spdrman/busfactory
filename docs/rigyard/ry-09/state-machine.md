# RY-09: the attempt state machine and the quarantine rule

This is what the code in `crates/busfactory-rigyard-offrig` does, written down so a reader does not have to read it. Kinds of evidence: the Offrig behaviours I lean on are INSPECTED (source at v0.11.3, `37fc3e412b4085fe1c1d673aaec9d5f329b06637`, links in `docs/rigyard/ry-03/FINDINGS.md` of #885) or TESTED (the rung 2 job in `EVIDENCE.md`). The behaviour of my own code is TESTED at rung 3 (the fake far end), which proves my state machine and says nothing about Offrig.

## The pieces

- **Journal** (RY-04, `busfactory-rigyard-journal`): job, attempt and receipt records. It owns the truth about an attempt's phase (`intent_written`, `launch_confirmed`, `closed`), whether it is held, and the receipts.
- **Handle table** (`handles.sqlite` next to `journal.sqlite`): one row per attempt with the lifecycle state, the start generation, the wrapper pid, the client pid, the heartbeat, the cancel request and the deadline flag. Rigyard answers status by id and kill by id from this table plus the journal. Offrig is never asked.
- **Wrapper** (`rigyard-wrap run`): a small process that claims the start, checks the argv against the closed list, starts the Offrig client in its own process group with the attempt id as the marker, writes a heartbeat, reads the event stream, and settles the attempt. On a stop it sends SIGTERM to the client, waits a grace period, then SIGKILLs the client's whole group.
- **Marker**: the attempt id, passed as `-e RIGYARD_ATTEMPT_ID=<id>`. It is in the client's argv (so a local scan of the process table finds the client and the wrapper) and in the remote command's environment (so a probe of the rig can find it).
- **Fake far end** (`examples/fake_offrig.rs`): stands in for Offrig and the rig. It speaks the event stream of the RY-03 simulator, runs a "remote" command in its own process group, writes the side-effect token, and can be told to lose the acknowledgment, hold at a phase, partition, delay or ignore a stop. Its assumptions about how the far end reacts to a disconnect are the ones I read in source, and they are exactly what rung 2 puts to a real worker.

## States

| state | meaning | journal phase | held |
|---|---|---|---|
| intent_persisted | the intent is in the journal and a start ticket exists; nothing was launched | intent_written | no |
| launched | a wrapper claimed the ticket; the client is being or was started | intent_written, then launch_confirmed | no |
| started | the client's stream showed `run_start` | launch_confirmed | no |
| running | started, and the wrapper has seen a stream event or a heartbeat since | launch_confirmed | no |
| cancel_requested | a stop was asked for (by id, by signal or by deadline), the end is not known yet | launch_confirmed | no |
| finished | the end is proven; the receipt says succeeded, command_failed, timed_out, rejected or infrastructure_failed | closed | no |
| cancel_confirmed | the end is proven and a stop was asked for; the receipt says cancelled | closed | no |
| unknown | the end is not proven | closed | yes |

The pure transition function is `lifecycle::next`. Its tests walk every state against every event: a finished or confirmed attempt takes no event, nothing moves back toward launched, and an unknown attempt leaves only through a probe that proves the process gone.

```
intent_persisted --claim--> launched --run_start--> started --tick or output--> running
launched|started|running --stop--> cancel_requested
launched|started|running|cancel_requested --proven end--> finished | cancel_confirmed
launched|started|running|cancel_requested --lost or not proven--> unknown
unknown --probe says gone--> finished (or cancel_confirmed when a stop was asked for)
unknown --probe says present or unreachable--> unknown
intent_persisted|launched --rejected before launch--> finished
```

## Classification: finished, failed, cancelled or unknown

`lifecycle::judge` turns what the wrapper saw into a journal outcome. It uses the journal's own `classify_offrig` when the stream ended with a `run_complete` event, and it never turns silence into a result.

| what the wrapper saw | outcome | verdict |
|---|---|---|
| `run_complete`, exit 0, no error | succeeded (runtime report) | finished |
| `run_complete`, non-zero command exit | command_failed | failed |
| `run_complete` with a signal after a stop was asked for | cancelled | cancelled |
| the same after a deadline | timed_out | failed |
| terminal `error` `config_error` or `daemon_unreachable` and no `run_start` | rejected (the client failed before it sent the request; real evidence T04 and T05 of RY-03) | failed |
| any other terminal `error` | unknown, client_lost | unknown |
| the client exited with no terminal event | unknown, report_missing | unknown |
| the client was killed by a signal and no report was read | unknown, client_lost | unknown |
| the wrapper itself died or stopped answering | unknown, client_lost, set by `reconcile_lost` | unknown |

Exit codes 124 to 127 are never read bare: a remote command that exits 125 is a command failure only when the report says the exit was its own. A transport error after the request may have left is never "infrastructure failed", because the command may still be running or may have finished.

## The quarantine rule

An attempt that ends unknown keeps its journal row held, which is the RY-04 rule, and Rigyard adds three things on top:

1. **The reservation stays.** `holds_reservation` is true for every attempt that is open or held, so admission (RY-05) must keep the capacity and the exclusive devices of that attempt. `quarantined()` lists them with their reservation id and target.
2. **No second attempt, ever, for that job.** `begin` refuses any job that had an attempt with an unknown receipt, held or resolved (`prior_unknown`). It also refuses while an attempt is open (`open_attempt`) and after a cancel was requested (`job_cancelled`). A probe can prove that a process is gone, but never that the command did not run, so after an unknown the job is not run again by Rigyard. A person or a policy outside RY-09 can submit a new job.
3. **Only a proven probe settles it.** `reconcile` takes the rig's answer (`probe_answer` over a listing): `gone`, `present` or `unreachable`. A listing counts only if it ends with the line `RIGYARD-PROBE-COMPLETE`, so an ssh failure or a cut listing is `unreachable` and never `gone`. `present` and `unreachable` change nothing. `gone` resolves the attempt with a second receipt (remote acknowledgement as end evidence): cancelled when a stop was asked for, timed_out when a deadline was, infrastructure_failed otherwise. The message on that receipt says the command's own result was not observed. Resolving releases the reservation and nothing else.

The probe that Rigyard runs against a real rig is PROPOSED and not exercised here: a listing of the processes whose environment holds `RIGYARD_ATTEMPT_ID=<id>`, ending with the completion line. RY-11 wires it. `rigyard-wrap reconcile` takes the listing on stdin, which is the documented reconcile command.

## The order of settling

The handle table and the journal are two SQLite files, so no single write moves both. `settle` checks that the handle may take the event, writes the receipt (`journal.close`), and only then moves the handle to its closed state. A kill in between leaves a handle that is still open and a receipt that exists, never a handle that says finished with no receipt. The next `settle` or `reconcile_lost` finds the attempt already closed, adopts the receipt that is there, and moves the handle to match it. A reader that sees the handle finished can rely on the receipt being there.

## Replay and stale starts

`begin` writes the intent and returns a ticket (attempt id and the owner generation). `claim` consumes it once, in one SQLite transaction:

| the start | refused as |
|---|---|
| an attempt id nobody issued | unknown_attempt |
| the id of an attempt that already ended | attempt_closed |
| an old or forged generation (the generation moves with `fence`, which RY-08 calls at a cutover) | stale_generation |
| a ticket that was already claimed | already_started |

A refused wrapper exits 65 before it starts any client and touches nothing but its own refusal. Tests for each name are in `rejected-paths.csv`.

## Status and kill by id

`status(id)` reads the handle row and the journal and answers: state, held, last class and verdict, wrapper and client pid, heartbeat, cancel request, and two liveness bits. Liveness is a scan of the process table for the marker, so a recycled pid is never mistaken for the attempt. `kill(id)` records the stop in the journal and the table, then asks the wrapper (SIGTERM) when it is alive, or kills the client's group directly when only the client is left. It never claims the remote command stopped: that takes the wrapper's report or a probe.

After a crash: `reconcile_lost(now, stale)` closes an attempt as unknown when its wrapper is not alive and its heartbeat is stale, and closes an unclaimed intent older than `stale` as rejected (never started). It leaves an attempt whose wrapper is alive and fresh alone, so a Rigyard restart does not take a running attempt away from its wrapper. It is not `Journal::recover`, which closes every open attempt.

## Wrapper exit codes

0 succeeded, 10 failed, 11 cancelled, 12 unknown, 64 argv rejected before launch or bad usage, 65 start refused, 70 internal error.

## What this does not do

- The probe and the Offrig client over a real SSH rig are not exercised (rung 1 cannot run, see #885).
- Write-back after a non-zero exit is not relied on (the upstream test is flaky at the pin).
- Exclusive devices are RY-05's. This ticket only says that a quarantined attempt must keep them.
- Fencing an old owner's wrapper that is still running (RY-08) is not done here. `fence` only invalidates tickets that were not claimed yet.
