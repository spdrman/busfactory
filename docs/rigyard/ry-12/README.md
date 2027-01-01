# RY-12: Wave Factory verification and viewer behaviour through Rigyard

Ref #864. This sits on RY-07 (#895) and RY-04 (#887); the files it borrows from them are not in my diff, except the three I extend (listed at the end).

Wave Factory (WF) still decides every verdict. Nothing here marks a wave accepted, merges, or releases, and no gate semantics change. Rollback: `rigyard-wf disable` (the RY-07 opt-in), after that nothing of this runs.

## Acceptance

| # | Line | State | Evidence |
|---|------|-------|----------|
| 1 | Prechecks, lane work, gate A, gate B, reruns and dry runs give the same verdicts as native | PASS on a fixture project (see limits) | TESTED, depot job 01a2c17a-7200-7199-bd10-63d1712034b0, `replay_864` (9 tests), table in `verdicts.csv`, log in `evidence/green3-*.log` |
| 2 | Stale, missing and warning-invalid receipts are rejected at consumption; exit 0 with a changed input digest is rejected | PASS | TESTED, job 01a2c16a-5eac-7091-b710-58b191cca80d (`recheck_864`, 22 tests, 20 cases in `matrix.csv`), and job 01a2c17a (a real bound gate run, rejected after a new commit with `input_changed`) |
| 3 | Exclusive devices are never held by two jobs at once, a held device blocks a conflicting job with a reason | PASS with a simulated device; a real device is UNPROVEN | TESTED, job 01a2c17a, `device_864` (10 tests) and `replay_864` device test (native and Rigyard both block and both say why) |
| 4 | Approval policy files and the human merge path are byte-identical before and after | PASS for the files on the fixture (tracked blobs, settings, `wave-factory.toml`); the human merge path never ran, so it is UNPROVEN. Patch scope INSPECTED | TESTED, job 01a2c17a: tracked blobs and `wave-factory.toml` unchanged around a gate and a precheck; the two patches touch only `machine/runtime.rs`, `machine/slot.rs`, `machine/state.rs` |
| 5 | The viewer displays the right queue state in the opt-in mode | PASS on the installed build: `rigyard-wf install` now applies both patches, and the machine view of the installed build lists a Rigyard waiter (see "Closed afterwards"). Before that it was UNPROVEN in the opt-in mode | TESTED, job 01a2c17a: viewer snapshot and `wave-factory machine` show 1 holding and 1 waiting in both worlds |

Why #864 is not closed by this PR: line 5 needs `rigyard-wf install` to apply the second patch too (named gap 1 below), and lines 1, 3, 4 were proven on a small fixture, not on a real agent session.

### Limits of what I proved

* The fixture is a tiny Cargo project on the aarch64 depot passenger with Wave Factory built from the pin 709816c7d34da9d44b962ac74896719bfb0a7aa1. A real multi-agent wave on a real project is UNPROVEN (needs a person to run one).
* `release dry` ran against a bare local remote with a fake `ssh` and `gh`; publish without the owner's words was refused with exit 2 in both worlds.
* The memory limit that WF reads through systemd does not exist on the passenger (`cannot run busctl`, same text in both worlds), so hard-limit lines stay UNPROVEN (needs #882).
* Counts, ordering and states only. No timing was compared; timed lines belong to the final benchmark phase.
* The viewer without the second patch was not run, so the claim that a Rigyard waiter is invisible to it is INSPECTED (a waiter leaves no `wait-N.lock`, `machine/state.rs` at the pin reads only those) and not TESTED.
* No UI was added, so there are no contrast figures to give.

## What the replay compares

`replay_864.rs` builds two identical worlds (own state, config, runtime dir, git config), one with the pinned native binary and one with the patched binary plus the hook, and runs the same command lines in both. For each one the exit code, stdout and stderr (paths, hashes and durations normalised) have to be equal, and for gates the `run.json` step names, commands, exits and warning counts too. The hooked world also has to show admissions in the ledger and nothing active afterwards, and the native world no ledger at all.

## Receipts at consumption

`rigyard-verify bind --run <folder>` writes one journal job, attempt and receipt per gate step and seals a bundle (`rigyard-evidence.json`) bound to the input digest (git tree), commit, gate policy, required step list, toolchain and receipt revisions. `rigyard-verify recheck --bundle <file>` collects every reason it rejects for and never says "accepted": exit 0 means "still holds, WF decides", 1 means rejected, 2 means error. The matrix with one test per case is in `matrix.csv`.

## Devices

A device hold takes a ledger ticket that names the device as `<project path>#<name>`, so the same name in two projects is two devices. `rigyard-wf device-hold --project P --who W --minutes M DEVICE -- cmd` waits for the ticket, then runs the native `wave-factory device hold` inside it, so the native flock is still taken. The waiting note reads "waiting for device <project>#phone, held by <reservation>".

## Viewer

`patch/wave-factory-queue-feed.patch` (in the RY-07 crate) makes `machine::state()` add the tickets in the holder registry that were not granted yet and whose process is still the one that wrote them. The registry now says `since` and `granted`. Both `wave-factory machine` and `wave-viewer` read that function.

## Named gaps (what I found along the way)

### 1. `rigyard-wf install` applies only the first patch

#### What was expected
The opt-in mode installed by `rigyard-wf install` shows Rigyard waiters in the viewer.

#### What actually happened
`install.rs` embeds only `wave-factory-admit.patch`. The queue feed is applied by `docs/rigyard/ry-12/run-verify.sh` only, so an installed build lists holders but not waiters.

#### Proposed solution
Make the installer apply both patches in order and extend its test (`install_859`) for the second file. I left it out because it changes RY-07's pin and numstat assertions.

#### Alternatives
Fold the feed into the first patch (one file, but RY-02's patch is already reviewed on its own), or have the viewer read the registry itself (a viewer change, larger than a 40 line patch).

Closed afterwards: the installer applies `wave-factory-admit.patch` then `wave-factory-queue-feed.patch` (`install::FEED_PATCH`, `install::prepare`), the feed reads `rigyard/holders` in the one Rigyard state folder, red test `the_installed_build_lists_a_rigyard_waiter_in_the_machine_view_866` (red: depot job 01a2c35a-64a1-7067-990b-ed5f5923f16b, the waiter was missing from the machine view of the installed build; green: 01a2c366-4dd2-757a-ae81-94b7aff8baae (the L suite, host and feed tests, installed build) and 01a2c376-c71b-71b3-8614-cab903cca798 (verify suite, wf suites, workspace guard, cli and admission crates, cutover, clippy)).

### 2. A device hold counts as one slot

#### What was expected
Like native, a device hold takes no slot.

#### What actually happened
The ledger refuses a request with zero slots, so the ticket takes one. With `slots = 1` a command inside the hold waits behind the hold itself (pinned by `with_one_slot_a_command_waits_behind_the_device_hold_and_says_why_864`).

#### Proposed solution
Let the admission crate accept a device-only ticket (slots 0 with at least one device).

#### Alternatives
Pass the ticket on to the command inside the hold so it does not queue again.

### 3. Smaller ones

* Binding a run is not atomic: if it stops half way, the next `bind` refuses on the idempotency key and the partial receipts stay (they are rejected at recheck as `step_missing`).
* A project reached through a symlink gets a different device id than the real path.
* A native `wave-factory device hold` started directly (not through `rigyard-wf device-hold`) is not in the ledger, though the native flock still stops two of them.
* The two patches are INSPECTED to change nothing in approvals, merge or release; the policy files of a real project were not part of the run.

## Checks

* Red first: `evidence/red-01a2c168-62cf-7051-aa99-cad69e49cbef.log` (all 37 verify tests failed on stubs) and `evidence/red2-01a2c171-8904-763a-93c9-a949ab182f47.log` (5 of 9 device tests failed, the replay did not compile without the feed patch).
* Green: jobs 01a2c16a (verify crate, 37 tests) and 01a2c17a (everything in `run-verify.sh`: verify 37, replay 9, device 10, wf admit/settings/switch/install suites unchanged: 15, 4, 6, 12 passed).
* Final combined job 01a2c182-7cbb-7132-8e90-18940e51e578 (`evidence/final-*.log`): `cargo clippy --no-deps --all-targets -D warnings` on my two crates exits 0 (`--no-deps` because `journal.rs` line 85 in #887 has a type_complexity lint that is not in my diff), then `run-verify.sh` with the same counts as above (verify 37, replay 9, device 10, wf suites 15, 4, 6, 12) and the workspace guard (17 passed).
* The guard fix is borrowed from #896 (RY-13), commit 0b14ea71 on `ry-13-cli-mcp-tui-routing`: `crates/busfactory-testkit/tests/workspace.rs` is byte for byte that file (blob dab32f94), so the two PRs merge without a conflict. Without it the guard fails on this stack, because `busfactory-rigyard-launch` (RY-06) has both `src/lib.rs` and `src/main.rs`. It passes in the final job.

## WRAPPER-CHECK

Follow-up items: `host::state_home` (reuse: the CLI, the hook setup and `rigyard-wf`), `host::machine_id` (reuse: the CLI probe and the hook refresh), `FEED_PATCH` (reuse: `prepare` and `install`), `install::earlier_state` (invariant: refuses the earlier folder, called by `rigyard-wf` and by the hook's gate).

New in `busfactory-rigyard-verify`: `Bundle`/`Binding`/`StepEntry`/`RunFacts` (contract: sealed, versioned evidence file; grouping), `RunRecord`/`StepRecord` (conversion: WF's `run.json`), `Facts` (grouping), `Rejection`/`Verdict` (contract: one code and sentence per reason), `Error` (contract), `bind` and `recheck` (invariant: the rules of this issue), `required_steps`, `gate_policy`, `toolchain_here`, `read` (conversion: repo files to digests, each does real work, none forwards to one call), `steps_of` (reuse: 2 callers), `toolchain` in the bin (reuse: 2 callers), `run::latest`/`run::read` (conversion). One-caller helpers I inlined at their call site: `device_hold` into the `device-hold` arm of `main` in `rigyard-wf`, and `go` into `main` in `rigyard-verify`. In `busfactory-rigyard-wf`: `Setup.devices`, `Holder.since`/`granted` (grouping with the rest of the holder record).

Borrowed from #896: `crates/busfactory-testkit/tests/workspace.rs` (see Checks).

Files of #895 that I extend: `crates/busfactory-rigyard-wf/src/admit.rs`, `src/holders.rs`, `src/bin/rigyard-wf.rs`, `tests/common/mod.rs`.

## Run it

```
busfactory depot run --project busfactory --profile unit-test --timeout 90m --cache-key ry12 -- sh docs/rigyard/ry-12/run-verify.sh
```

## Closing the gaps (follow-up PR)

Red first, committed before the code: job 01a2c354-9fce-7376-85b3-451175be489d (compile errors for `host` and `FEED_PATCH`, L26 failed with the default CLI seeing 0 slots in use, L27 showed the missing feed in a `diff -r`, the docs test had no L26 row; 26 of 28 L tests passed) and job 01a2c35a-64a1-7067-990b-ed5f5923f16b (the installed build did not list the waiter). Green: job 01a2c366-4dd2-757a-ae81-94b7aff8baae (host 2, feed 2, installed build 1, L suite 28, docs 2). Regression on what I touched: job 01a2c376-c71b-71b3-8614-cab903cca798 (verify, wf suites, workspace guard, cli and admission crates, cutover_860 17, clippy `--no-deps -D warnings` clean). Logs are in `evidence/gaps-*.log`. In the first regression run the cutover fixture of RY-08 failed to read the install record, because the record gained `feed_patch_sha`; I added the field to that fixture.

One flake: in one L suite run (job 01a2c35d-ae6f-72fb-a08e-2cb82d32f213) the native side of L04 showed 4 programs alive by /proc sampling with a limit of 2 (Rigyard 2). The next two runs showed 2. Review found the cause in the sampler, not in either admission (INSPECTED, the cause INFERRED: the pids of that sample were not kept): it read the end lines of the log first and then walked /proc, so a program that wrote its end line during the walk and the program that took its slot later in the same walk were both counted, and two slots turning over at once give 4. The hook's poll puts a gap before the next Rigyard start, which is why only the native side showed it. The sampler now reads the end lines after the walk. RY-06 found the same one-over reading in its own /proc sampler.

Upgrade from an earlier build (review finding): the adapter kept its state in `$XDG_STATE_HOME/rigyard/wf` before this change, and nothing read that folder afterwards, so an earlier install record, owner file, switch list and saved settings were dropped without a word (a native owner turned into no owner at all). And `install::record` turns a parse error into "not installed", so a record without `feed_patch_sha` made `uninstall` say nothing is installed while `install` refused because the kept binary is in the way. Now `feed_patch_sha` defaults to empty (status then says the build has no viewer feed patch), and `rigyard-wf` and the hook stop with a message that names both folders while any of those files is still in `rigyard/wf`. The installed build carries the feed patch now, so its machine view counts a Rigyard waiter: `a_command_waiting_for_rigyard_holds_no_native_slot_while_a_native_waiter_does_859` expected "0 waiting" and failed on this head with the real binary (job 01a2c3b0-9ee9-70e1-adf1-1b467b1ba2bd, the earlier runs of this PR did not run wf_859 with the real binary). The waiter shows as 1 waiting and still holds no native slot and leaves no wait file, which is what the test is about, so it now expects 1. Green with the real binary: job 01a2c3b1-feaa-7700-b3a1-15a20e820feb, wf_859 20 of 20.

Red first: `tests/upgrade_866.rs`, 3 of 3 failing on the earlier head (job 01a2c3a6-ed14-7282-8ffe-0999c0adc99c). Green: job 01a2c3a8-59c1-7108-adec-80d825829fc3, the whole `busfactory-rigyard-wf` crate passed (upgrade 3 of 3), clippy `--no-deps -D warnings` clean on the wf and compat crates, and the 20 client L run three times with the new sampler: L04 peak 2 and 2 in each. No release ever carried the adapter, so only hosts that ran it from a branch are affected.

Line 3 and line 4 are unchanged: the device is simulated, and the human merge path (an owner running a real merge or release publish) never ran, so that half of line 4 is UNPROVEN. What would prove it: a run of a real merge on a real project by a person.
