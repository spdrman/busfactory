# RY-02: Wave Factory native admission trace

This is a documents-only ticket. I read Wave Factory at `709816c` and wrote down every place where a command can enter its slot manager, who owns it once Rigyard is in, how I keep it, and which test will check that. Nothing of Wave Factory was built or run. The issue says the trace is by reading, and its fourth acceptance line wants every runtime claim to stay UNPROVEN until RY-07 checks it. The one depot job of this ticket only checks that the patch file applies at the pin (passenger `01a2c04a-0800-70e8-8b67-def74402f7ea`, exit 0, `apply-check.txt`).

## What is in this folder

| file | what it is |
|---|---|
| `matrix.md`, `matrix.csv` | 49 rows, one per chokepoint, with 127 file and line permalinks at the pin |
| `behaviours.md`, `behaviours.csv` | 44 behaviours RY-07, RY-12 and RY-14 must preserve, each with the upstream test that checks it today and the Rigyard test that has to exist |
| `patch-proposal.md` | the default-off admission step before the native wait in `in_slot`, six seams compared, twelve red tests listed |
| `wave-factory-admit.patch` | the same step as a real `git diff` against `709816c` (2 files, +58 -4), carried by Rigyard so nothing waits for upstream |
| `apply-check.txt`, `pin-709816c/` | the depot output of `git apply --check` and the two pinned files it ran on |
| `uncertainties.md`, `uncertainties.csv` | 15 open questions, each with the ticket that settles it and a way to find out |
| `commands.csv` | the commands each workflow step runs, from `plugin/workflows/wave.js`, `wave-factory.toml` and the template |

## Pins and labels

Depot (this repository) `a773aaf`, Offrig v0.11.3 `37fc3e4` (not used here), Wave Factory `709816c7d34da9d44b962ac74896719bfb0a7aa1`.

INSPECTED means read in source at the pin, with a permalink at that commit. PROPOSED is a plan. UNPROVEN is a claim about what happens at run time that nobody ran. UNKNOWN has no evidence either way. UNRUN is a test that exists upstream and was not run. In the matrix every row is INSPECTED, 19 rows carry an UNPROVEN runtime claim and none carries an UNKNOWN one. The one TESTED claim is that the patch file applies at the pin.

## What I found

- **No existing seam is enough.** The kept wrapper (sccache and friends) is called inside the slot, after the native wait, so it cannot be Rigyard's admission without Rigyard holding a native slot while it waits. Rows C04 and R09.
- **One small seam is.** A default-off step in `in_slot` after the nested-bypass check and before the native wait. It touches no config key, so older binaries that share `machine.toml` keep working; they ignore it, which means a host with an old binary is silently native (U14).
- **Replacing `slot` as a whole would lose things.** Test records, the exit and signal mapping, the oom attribution and the parent watch all live in `run_in` and `child::run`. Rows R07 and R08. The seam has to be a step before the wait.
- **Prefixing gate steps is a trap.** The gate compares steps by their `run` text and records it, so a prefix makes main's steps look lost and run twice. Row G04.
- **The native deadlock escape is unbounded.** After ten seconds without CPU the first in line starts beside the others, and nothing counts how many do. Gate L asks for bounded progress, so RY-07 replaces this on purpose. Row R10.
- **Some paths stay outside any admission.** Non-cargo gate steps (node, Playwright), compilers nobody calls through the wrapper, build scripts at run time (U03), git hooks. Rows G03, C05, C06, H02. They stay outside admission, and RY-12 lists them as rejected by name, which is a finished state.
- **The pin is no longer upstream main.** Upstream released v0.2.0 (`4dc40e0`) after the pin. At the stat level `slot.rs`, `queue.rs`, `settings.rs` and `steps/run.rs` are identical; `enter.rs`, `claude.rs`, `supervise.rs`, `owner.rs` and `cli.rs` changed. The matrix is at the pin. U08.

## How I checked my own permalinks

Every permalink in `matrix.csv` has a text needle. I read each file at the pin with `git show` and confirmed the needle is inside the cited line range: 127 of 127 match after one wrap fix (a doc comment that spans two lines). Every upstream test named in `behaviours.csv` was checked the same way: the function name is on the cited line. That proves the links point at the text I describe. It does not prove the behaviour.

## Acceptance

| line | status | evidence |
|---|---|---|
| Every execution chokepoint (shell, hook, compiler, runner, gate, precheck, device, release) has a row with permalinks at the pin | PASS (INSPECTED) | `matrix.md` classes shell, hook, compiler, runner, gate, precheck, device, release, plus workflow, viewer, setup; needle check above |
| The matrix covers every behaviour RY-07, RY-12 and RY-14 must preserve and names the test for each; no row says unknown without the ticket that will find out and the way it will | PASS (document level) | `behaviours.csv` (every row names an upstream oracle or says none exists, and a proposed Rigyard test), `uncertainties.csv` (every row has the ticket that settles it and a method; the one that only a live host session can settle, U01, is UNPROVEN with the follow-up named and holds nothing). The tests are PROPOSED and not written. Whether the list is complete is a judgement from reading, and RY-07, RY-12 and RY-14 are where a gap would show |
| The patch text and the patch file exist, and the file applies cleanly at the pin (check run through the depot) | PASS (text PROPOSED, apply check TESTED) | `patch-proposal.md`, `wave-factory-admit.patch`, `apply-check.txt`: passenger `01a2c04a-0800-70e8-8b67-def74402f7ea`, state succeeded, exit 0, input blobs equal to the `index` lines. Compile and behaviour are UNPROVEN until RY-07 |
| Every runtime claim carries UNPROVEN until RY-07 checks it | PASS | the `runtime_status` column of `matrix.csv`; no row claims a run, and the matrix has no UNKNOWN left |

Gate L stays **UNPROVEN**. This ticket supplies the map RY-07 and RY-12 are blocked on and proves no behaviour.
