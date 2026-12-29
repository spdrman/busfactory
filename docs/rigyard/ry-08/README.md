# RY-08: One owner of admission at a time, with drain, fence and rollback

Builds on #895, so it merges together with #895, #892, #891, #887 and #881. Ref #860.

I gave a computer exactly one owner of admission at a time, native Wave Factory or Rigyard, with a generation number that only goes up. An operator command (`rigyard-wf cutover --to native|rigyard`) hands it over: it stops new starts, waits for admitted work, switches, and fences the old generation. Every file it touches is copied first, so `--rollback` puts the previous owner and the exact bytes back from any step, and the next job heals a cutover whose process died. The open ended waits are bounded now.

Evidence kinds follow the EPIC: INSPECTED (source at a pin), TESTED (command plus depot passenger id), PROPOSED, UNKNOWN. No benchmark and no timed measurement was run: every number here is a count, an order or a state. The waits in the tests use limits of one to two seconds to see a bound end, which proves the bound ends, not how long anything takes.

## How it works

- `owner.json` in the state folder: `{owner, generation, draining}`. Absent means nobody has ever run a cutover, and the RY-07 per-project switch behaves exactly as before (named in the gaps). The generation is the ledger's own owner generation, so a stale ledger handle is fenced by the ledger itself (RY-05), not by a convention.
- The ledger has a new close switch (`set_closed`, `is_closed`, events `CLOSE` and `OPEN`). While it is closed `admit` grants nothing, inside the same transaction that grants, so a start cannot slip in after a drain began. A native owner keeps it closed, which is what stops the Rigyard side from admitting while native owns.
- `rigyard-wf-admit` reads the owner on every poll. Native: granted at once, the ledger is not touched. Rigyard: the ledger, at the generation it adopted. Draining or a cutover in progress: it waits and says why once. A cutover whose process is gone: it settles it itself (forward after the owner was switched, back before) and goes on. A ticket of an older generation is cancelled and asked again under the current one.
- `cutover.json` is a journal written before anything changes, with a pre-image of every settings file, the switch list and the saved copies under `cutover/`. Rollback restores those bytes. If a file differs and neither carries the admit variable nor equals a saved original it was changed by hand, and the rollback refuses to touch it and says so.
- One cutover at a time (`cutover.lock`, a flock that dies with the process).

### The numbered steps (each one is a kill point of the harness)

| # | native to Rigyard | Rigyard to native |
|---|---|---|
| 1 | start | start |
| 2 | journal written (pre-images saved) | same |
| 3 | ledger closed to new starts | same |
| 4 | owner file says draining | same |
| 5 | drained: no admitted job, no native slot flock held | drained: no admitted job |
| 6 | settings switched on, one kill point per project (2) | queued tickets cancelled |
| 7 | (second project) | generation claimed, stale reservations released |
| 8 | generation claimed, stale reservations released | owner switched |
| 9 | owner switched | ledger closed for the native owner |
| 10 | ledger opened for Rigyard | settings switched off, one kill point per project (2) |
| 11 | | (second project) |

Before the owner is switched an error rolls back by itself and says so. After it, the error says to run `cutover --recover`. Rollback has its own kill points (ledger closed, one per project, switch list and saved copies, new owner fenced when it had been switched, owner put back, ledger put back; 6 or 7 of them) and the harness kills it at each one too.

### Bounded progress and the degraded modes

| Situation | What happens | Limit |
|---|---|---|
| Queue stuck, no slot becomes free | the job ends with exit 75 and "waited N s for a slot and none became free, which is the limit: nothing was started (reason)", its ticket is cancelled | `RIGYARD_WF_WAIT_SECS`, default 900 |
| Cutover in progress or draining | the job waits and says why once, then goes on under the new owner | same limit, then exit 75 |
| Owner or ledger cannot be read while Rigyard owns | no grant: exit 75 with "rigyard owns admission here but its ledger cannot be used ... nothing was started" (or "who owns admission here cannot be told") | the smaller of the limit and 30 s |
| Asked under a generation that is not current (`WAVE_FACTORY_ADMIT_GENERATION`) | exit 75 naming both numbers, no ticket is made | at once |
| Drain does not finish | the cutover rolls back and names who still holds a Rigyard slot or a native slot | `--drain-wait`, default 300 s |
| No cutover ever ran (legacy) | RY-07 behaviour, including its one note and grant when the ledger cannot be opened | none, unchanged |

Nothing falls back to an unlimited start any more once an owner is recorded.

## Acceptance

Rung A: the real `rigyard-wf`, `rigyard-wf-admit`, ledger and files in a depot passenger, no Wave Factory binary. Rung B: the RY-07 script, with the real patched and unpatched Wave Factory built at the pin (see the last section).

| # | Line | Result | What ran |
|---|------|--------|----------|
| 1 | At every interruption point at most one active owner (a probe that tries to start work under both owners) | UNPROVEN as written: the probe only reads the owner file on the native side and never starts native work, and sessions without the hook are not fenced. At the gate level (rung A) there is one owner at every point | The cutover process was aborted at each of its 10 steps (native to Rigyard) and 11 steps (Rigyard to native), and the rollback at each of its 6 or 7. At each point the probe made a real ledger start attempt (submit, admit) and read who may start natively from the owner file: never both (`step-table.csv`, 21 rows). A real job through the admit program then ran at every one of the 21 points and was granted under the owner that the settle left (`heal-table.csv`); where the project was not switched on yet the job never asks the gate, and the settle was `cutover --recover` |
| 2 | Settings and `settings.local.json` byte identical to the pre-cutover copy after rollback | PASS | Same matrix: after every rollback, both settings files (one existing, one absent with its folder), `machine.toml`, the switch list and the saved copies compare equal to the state before the cutover, byte for byte, 21 times, plus the rollback killed at each of its points and run again. A round trip native, Rigyard, native gives the original bytes back too |
| 3 | No job stranded, no reservation leaks, ledger zero when idle | PASS | 20 clients on 2 projects, 2 slots: 2 admitted jobs ran while the cutover to native drained, 18 queued behind them were held back (the ledger showed no new admission), then all 18 were granted under the new owner, 0 stranded; ledger active 0 and queued 0 and `check()` empty afterwards (`evidence/ledger-dumps-20-clients.txt`). After every rollback in the matrix: active 0, replay check empty. A drain that times out leaves the running job alone and rolls back |
| 4 | A stale owner's attempts are rejected by generation number | PASS | A handle opened before a claim gets `Fenced {adopted 3, current 4}`; a closed or reopened ledger refuses a stale handle too (admission crate, 4 tests); a waiter queued under generation 3 is cancelled, asks again under 4 and is granted there, while the reservation that the claim released is not counted; a client that says it was asked under generation 2 when the host is at 3 is refused with exit 75 and makes no ticket |

Caveat on line 1: the probe's native voice is a read of the owner file (the admit program grants natively exactly when it says native, which the tests of the native owner and the heal matrix show with real jobs), not a native program that was started at the interruption point. A native session that was started before the switch, or one that runs without the hook, is not fenced at all: nothing in this change can see it, and the drain only sees native slots that are held at that moment. That part is UNPROVEN and I list it under the gaps. So I use `Ref` and not `Closes`.

Gate L stays UNPROVEN: it also needs RY-12, RY-13, RY-14 and the lines that need a writable cgroup tree (#882).

## Evidence

Depot passengers (project busfactory, cache key ry08, build profile):

- red run `01a2c16c-e50a-7356-bdc6-f2ab33736f45`: 21 new tests fail (4 ledger, 17 cutover) on the stubs committed first (70807f62; formatting of two files changed afterwards), the 78 older tests pass. Log: `evidence/red-01a2c16c-e50a-7356-bdc6-f2ab33736f45.log`
- green run `01a2c17b-9023-76b8-a306-3de9e95d15db`: rustfmt clean, clippy `-D warnings` clean for `busfactory-rigyard-wf` with `--no-deps`, 21 new tests and 78 older ones pass. Its log is in `evidence/`, and the two tables and the ledger dumps come from it
- final run after inlining helpers: `01a2c17e-d43b-7183-80e3-5c58286782b0`, the same gates, 99 tests passed (4 + 41 + 15 + 17 + 4 + 6 + 12), 0 failed
- rung B, `01a2c188-66a3-711a-b8f2-93548daad239` (`sh docs/rigyard/ry-07/run-wf.sh tests`: Wave Factory cloned and built at the pin inside the passenger, the real patched and unpatched binaries, test threads 1): 72 passed and 1 failed. Passed: the 17 new tests, admit 15, install 4, settings 6, switch 12 and 18 of the 19 tests of `wf_859`, which drive the real binaries through the changed admit program (26 recordings equal with the hook set and with it unset, 14 admissions through the ledger, none left held). The one failure is `the_installer_refuses_another_commit_and_a_dirty_tree_859`: `git clone --local` in that passenger's temporary folder died with "Invalid cross-device link" before reaching any code of mine, and I did not touch the installer. It is the passenger, not this change, but I did not get a run where it passes, so I do not claim it. Log in `evidence/`

`step-table.csv`: the 21 kill points, what was interrupted, the owner file then, who could start, rollback result, file hashes after it (compared to the hashes before in the test, the `machine.toml` hash differs between rows because each row has its own temporary folder in its paths). `heal-table.csv`: the same 21 points settled by the next job. I made both from the `EVIDENCE` lines of that run with a small script, no value was typed in.

Clippy: the ledger crate of #891 has six clippy findings of its own (`ledger.rs` 531 and 985, `model.rs` 14 and 16, `plan.rs` 111 and 287, all in lines of the base), so I ran clippy on `busfactory-rigyard-wf` with `--no-deps`, as asked. The single batch review can fix them in #891.

## Gaps I found (named, not hidden)

- A native session that has no hook, or that started before the switch, still starts work natively whatever the owner says. The drain only waits for native slot flocks that are held when it looks. UNPROVEN, and not fixable from outside Wave Factory.
- The native standstill escape (the first in line starts beside the others after ten seconds without CPU, no count) sits inside Wave Factory's own queue behind the grant. RY-07's patch does not touch it, and I did not change the patch. Under a Rigyard owner it can still start one program beside the limit. A patch v2 that bounds it is PROPOSED only.
- A host that never ran a cutover keeps the RY-07 behaviour, which includes granting natively when the ledger cannot be opened. The bounded refusal starts at the first cutover.
- Hand edits made to a settings file during a cutover are lost when it is rolled back if the file still carries the admit variable; a file that carries neither it nor a saved original is left alone and the rollback stops.
- Waiting jobs of a cutover that goes to native are asked again, not refused, so a cutover is invisible to them. A job that runs into a limit sees exit 75 and has to be started again.
- Hard limits (cgroup) are not part of this change: UNPROVEN, #882.

## Rollback

`rigyard-wf cutover --rollback` from any state with a journal, `--recover` to finish forward or back as the state says, and the next job does the same by itself. Without a journal both say so and change nothing. If it cannot run (a file changed by hand, a ledger that cannot be opened) the cutover stays unfinished and the jobs of a Rigyard owner refuse after their limit; `rigyard-wf status` says what is wrong. The cutover command stays an operator action: nothing starts one by itself.

## WRAPPER-CHECK

- `Owner` (contract: serde and clap), `Custody` (grouping, on disk JSON), `Journal`, `Kept` (grouping, on disk JSON), `Run` (grouping of what a cutover is given; `Run::new` has two callers, the CLI and the admit program), `Gate` (contract between the cutover module and the admit program), `Stop`, `Held`, `Queued` (conversion of the ledger error and the result of `hold`, which `run` and its queue loop both read).
- `owner::{file,read,write}`, `Owner::other`, `cutover::{gate,pending,try_lock,open,journal_file,images,copy_tree,read_if_there,early,finish,restore,settle}`, `holders::sweep` (the ledger sweep that `admit` had inline, now also used by the drain), `admit::{now,patiently}`, `install::admit_program` (the install check that `enable` had inline, now also used by `cutover`), `switch::list_file`, `Ledger::{set_closed,is_closed}`: two or more callers each.
- Inlined at their one call site (same behaviour, same tests): `admit::hold` into the `run` loop (it reuses the `POLL` already in `run`, and `HOLD_POLL` and `REFRESH` now sit at the top of that closure), `cutover::go` into `cutover::cutover`, and `handover_command` into the `cutover` arm of `main` in `rigyard-wf`. Where the body uses `?` the inlined code is a closure called on the spot.
- One-caller item kept: `cutover::describe` (conversion: it turns the private cutover journal and lock into the status line). Its only caller is the `rigyard-wf` binary, and inlining it there would force `pending`, `try_lock` and `Journal` to become public, which moves the rules about a half done cutover out of the module.
- Consts `REFUSED`, `SETTINGS`: used in several places. `paths::runtime_dir` and `owner::clear` I inlined at their one caller.
- Test-only helpers sit in `tests/`.

## What needs a person or a host

- Nothing for the acceptance lines. Two things stay UNPROVEN: a native start that skips the hook (no way to observe it from here) and anything with a real cgroup tree (#882).
- The step tables are the proof of the order of steps. Nothing timed was measured; if the later benchmark phase wants the drain duration, it needs a MERCURY turn through `bench-queue.sh`, and I wrote no benchmark.

No UI exists in this change, so no contrast figures apply.
