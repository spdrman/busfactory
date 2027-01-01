# RY-08 line 1: real Wave Factory work through both doors at every cutover step

Ref spdrman/busfactory#860. Kinds as in the EPIC (INSPECTED, TESTED, PROPOSED, UNKNOWN). No benchmark or timed measurement: the only numbers are counts and a bounded wait.

RY-08 left line 1 UNPROVEN because the probe's native voice was a read of the owner file. The write-up named the fix as its first alternative: start a real native program. That is this change. Two tests in `crates/busfactory-rigyard-wf/tests/cutover_860.rs` use the real patched Wave Factory at the pin (709816c, built in the passenger by `run-wf.sh`). For every one of the 21 kill points of the cutover (10 to Rigyard, 11 to native) they kill the cutover there, then start at the same time through the real binary: one program without the hook (the native door, a session that never heard of Rigyard) and three with the hook set (the Rigyard door). Each program writes a start and an end line, so overlap is counted from the order of the lines.

Run: `sh docs/rigyard/ry-08/run-real.sh all` (red then green), depot project busfactory, cache key ry08real.

- Red: both tests fail because no Wave Factory binary is given (RIGYARD_WF_REQUIRE set), job 01a2c359-ec7e-72f3-9bff-ba5d349b49f5. Its green stage failed twice on faults of mine in the probe (see below), kept as `evidence/real-doors-first-...log`.
- Green: 2 passed, 0 failed, job 01a2c386-e92b-768d-ba3c-13f860fb8592 (21 rows). Final run on the head after I inlined the one-caller probe: 2 passed, 0 failed, job 01a2c38f-1af3-7333-8a4a-fa8d0bcb6825, the 21 rows of `real-doors.csv` and the log in `evidence/` come from it.

## What the 21 rows show

- At no point did the ledger admit anything while the owner was native (ledger admits 0 on every row where the owner after the probe is native), and at every point where the owner was Rigyard after the probe, each of the three hooked starts went through the ledger (admits 3). The probe itself settles a half done cutover (the next job heals it), so the owner after the probe is the settled one: rows at steps 7 of the cutover to native and 8 of the cutover to Rigyard show the healing going back to the previous owner.
- The most programs running at once was 2 on every row, which is the slot limit. The native queue stays behind the grant, so it bounds everything whoever owns admission.
- Every hooked start ended 0 (none refused, none stuck), the ledger was back to no active reservation after the hook gave its reservation back, and the ledger replay check was empty.
- The native door started its program with exit 0 on all 21 rows, whoever owned admission. That is the named gap, now shown with a real start: a native session without the hook, or started before the switch, is not fenced by an owner change. It is still bound by the native slots.

## Verdict for line 1

The probe the line asks for (start work under both owners, at every interruption point) now ran with real starts: PASS for hooked work, at the 21 points where a cutover stopped. A native session that skips the hook is not fenced by an owner change: it started on every row whoever owned admission, and only the native slots bound it. That is a named gap, not a PASS. The rows are taken after the cutover was killed, so none of them starts work while a cutover runs.

## What the rows could not see (review note)

Reading the drain of a cutover to Rigyard: it waits until no native slot file is locked, and a project only gets the hook once that drain is over. A native client that is still waiting in Wave Factory's own queue holds no slot lock, so if the drain samples in the gap between one program giving its slot back and the waiter taking it, it sees no locked slot, switches, and the waiter then starts natively, outside the ledger. It depends on timing, so the rows could not show it either way. That is the named gap above (work that never went through the hook), at the one moment the drain could have closed it. Wave Factory work stays inside the native slots either way, but a rigyard CLI job shares the ledger once #907 is in and takes no native slot, so the two together can go over the limit. INSPECTED, not run: the drain could also wait for Wave Factory's `wait-*` files, which needs a reading of when the pin writes and removes them (PROPOSED). Under a native owner the hook itself is off (the cutover to native switches the projects off), so a hooked start never takes that path.

Lines 2 to 4 are unchanged (PASS, as in README.md).

## What I got wrong before the green run

- The first run had 4 programs at once: the test's run folder did not exist, so the native queue could not start and failed open. The fix is the folder (mode 0700). It is a reminder that the hook's fail-open path (RY-07 gap) is quiet.
- The second run counted one reservation too many right after the programs ended: the hook gives it back a moment later. The test now waits for the ledger to reach zero (bounded by 30 s) instead of reading it once.

## WRAPPER-CHECK

In `cutover_860.rs`, all test support: `real_patched` (reuse, two tests), `Host::real` (reuse, two starts), `Host::real_slot` (called for both doors, one fn for what differs only by the hook), `real_native_start` and `real_rigyard_start` (reuse, passed as the two starts), `real_door_matrix` (reuse, two callers). I inlined the one-caller `Probed` and `probe_both_doors` into `real_door_matrix`. Clippy was not run on this change.

No UI, so no contrast figures.
