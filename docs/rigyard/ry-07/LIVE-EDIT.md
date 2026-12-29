# RY-07 line 2: a live edit of reserve_gb and memory_gb

Ref spdrman/busfactory#859. Kinds as in the EPIC (INSPECTED, TESTED, PROPOSED, UNKNOWN). No benchmark or timed measurement: the tests use counts and states, and one bounded wait of under a second to see that a command has not started.

Line 2 said "a live edit is shown for slots only", so a live edit of memory_gb and reserve_gb was UNPROVEN. I added three tests to `crates/busfactory-rigyard-wf/tests/wf_859.rs`, against the real patched binary at the pin (709816c), run with `sh docs/rigyard/ry-07/run-live-edit.sh all` (depot, project busfactory, cache key ry07live).

- Red: 4 failed because no Wave Factory binary was given (RIGYARD_WF_REQUIRE set), job 01a2c366-86f1-71dd-a54c-98de4012fcf3.
- Green: 4 passed, 0 failed (the three new tests and the older slots test), job 01a2c373-6985-73ca-b3df-256faffaedfa. Final run on the head after I inlined a one-caller helper: 4 passed, 0 failed, job 01a2c38a-659d-7705-ae2f-c1937fb7230e (30526603264 and 30678413312 bytes available of 33483431936, reserve_gb 30 held the command back, reserve_gb 0 let it start, native and hook). Logs in `evidence/`.

## What each test shows

- `a_live_edit_of_reserve_gb_lets_a_command_waiting_for_memory_start_natively_859` and `..._through_the_hook_859`: the test reads MemAvailable, sets `reserve_gb` two GB above it (and `memory_gb` to the computer's size, so the file stays valid), starts one holder, then a second command. The second one stays waiting (not started after 0.9 s). The test then rewrites `machine.toml` with `reserve_gb = 0` while it waits, and the command starts and ends 0. Both with the hook unset and with the hook set and the project switched on. In the green run: 24073863168 bytes available of 29379211264, reserve_gb 24 held it back (native), 23930130432 available, reserve_gb 24 (hook). If the host has too little memory in use to build a shortage the test prints UNPROVEN and returns, so on an idle big host it proves nothing; it did not do that here.
- `a_live_edit_of_memory_gb_changes_the_limit_both_status_commands_print_859`: `machine` of the native tool and `rigyard-wf status` both print `limit: 1.0 GB` and then `limit: 2.0 GB` after the edit, and agree with each other.

A thing I got wrong first, recorded because it is how native works: my first version had no holder, and the command started at once. Wave Factory does not ask the memory question when nobody holds a slot ("one program always runs", INSPECTED in `queue.rs` of the pin). The test now starts a holder first.

## Verdict for line 2

- slots, zero values, printed numbers, live edit of slots: PASS (as before).
- live edit of reserve_gb takes effect on a waiting command, native and through the hook: PASS (new, job above). Through the hook it is Wave Factory's own memory check behind the grant that held the command back, not the ledger: the hook asks for 0 bytes and the ledger takes reserve_gb off the computer's total, not off what is free, so it admitted at once (INSPECTED, `refresh` in admit.rs). So the hook test shows the native check still reads a live edit behind the hook; it does not show Rigyard holding anything for memory.
- live edit of memory_gb: the limit it prints changes and both tools agree (PASS). What memory_gb enforces is the shared slice of the agent sessions, which needs a writable cgroup v2 tree and systemd (#882): UNPROVEN. So the line stays UNPROVEN as a whole, narrowed to that.

Lines 1 and 5 are unchanged: line 1 needs a live agent session to show that the host CLI applies the main checkout's settings to commands in sibling worktrees (UNKNOWN, D8), and line 5 needs #882.

## WRAPPER-CHECK

I inlined the one-caller `meminfo_bytes` into `reserve_gb_live_edit`. `reserve_gb_live_edit(hook)`: reuse, two callers (the native and the hook test).

No UI, so no contrast figures.
