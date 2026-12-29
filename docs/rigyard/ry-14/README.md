# RY-14: Prove local drop-in compatibility

I wrote one suite (crate `busfactory-rigyard-compat`, test `compat_866`) that feeds the same inputs to native Wave Factory (pin 709816c) and to the patched build with Rigyard as owner of admission, on fixture projects in temporary folders, and compares exit codes, signals, output, order of starts and ledger counters. Every line of the L list got a native result, a Rigyard result, a verdict and its evidence: `matrix.csv`. What was run against which versions, and every gap, is in `supported.md`.

Builds on #897, so it merges together with #897, #898, #896 and the others you read (#895, #892, #891, #887 and below). Borrowed files in the base are the merge of #898 and #896 into #897; the PR base is the branch `ry-14-merge-base`, so the diff has only my files. The one borrowed file I changed is `crates/busfactory-rigyard-cli/src/state.rs` (the host id, finding G13).

## Acceptance

| Line | Verdict | Evidence |
|---|---|---|
| Every L item has a native result, a Rigyard result and a verdict | PASS (the matrix is complete: 31 PASS, 5 UNPROVEN named; the two GAP rows G01 and G02 are closed as L26 and L27) | `matrix.csv`, depot passenger 01a2c1c0-0b6b-723f-88e2-2517e53304ee (`evidence/depot-run-5.log`): 27 tests ok, 2 docs tests ok |
| 20 clients: admitted concurrency never above the limit; after a reduction to one slot no new start until running is below one | PASS | L02 (peak 2 by log and by /proc sampling, both worlds, 20 of 20 ended, ledger check empty), L03 (machine set and hand edit; Rigyard 0 starts while one ran, native started 1, recorded as G06) |
| Timed lines listed under B2 and UNPROVEN | PASS (listed, not run) | T01, T02 in `matrix.csv`; MERCURY ask below |
| OOM counters zero for admitted work or attributed to the right job | PASS for zero, UNPROVEN for attribution | L05: host wide `oom_kill` moved by 0 in both worlds; attribution needs hard limits (L06b, #882) |
| Supported versions and gaps table in the repository docs | PASS | `supported.md`, checked by `docs_866` (the two patch hashes, the pin, 13 named gaps) |

I did not use "Closes" because L06b, S01, S02, T01 and T02 stay UNPROVEN until a host or a person supplies them.

## Depot jobs

- Run 1, passenger 01a2c1a4-c204-7053-9e15-29d546ae24ff: 19 passed, 8 failed, docs tests 0 of 2 (red as intended: the documents did not exist). `evidence/depot-run-1.log`.
- Run 2, passenger 01a2c1ab-dc16-73a7-97af-78a08fe4c483: 22 passed, 5 failed. `evidence/depot-run-2.log`.
- Run 3, passenger 01a2c1b3-8a8c-755b-aede-0cc8182b029d: 27 passed, docs tests 0 of 2 (still red, written after). `evidence/depot-run-3.log`.
- Run 4, passenger 01a2c1bb-841a-75f6-9c79-e843481f972f: 27 passed, 2 docs tests passed, clippy clean. `evidence/depot-run-4.log`.
- Run 5, the final one, passenger 01a2c1c0-0b6b-723f-88e2-2517e53304ee, after I inlined four more single caller helpers: 27 passed, 2 docs tests passed, clippy `--no-deps --all-targets -D warnings` clean for my crate, same verdict on all 32 rows it prints. `evidence/depot-run-5.log`. The matrix text comes from run 3.
- The compile check before them: `cargo check --locked --tests -p busfactory-rigyard-compat`, succeeded.

`run-l.sh` builds both Wave Factory binaries from the pin in the passenger, runs the suite, clippy and the docs tests. Run it with `busfactory depot run --project busfactory --profile unit-test --timeout 90m --cache-key ry14 -- sh docs/rigyard/ry-14/run-l.sh`.

## What I found along the way

Folded in here, no new issue.

## What was expected
The `rigyard` CLI and the Wave Factory adapter, pointed at one ledger, see one host and one set of slots.

## What actually happened
They made two hosts (G13): the CLI took its host id from /etc/machine-id or boot_id, the adapter from machine-id, dbus machine-id or the host name, so a CLI job did not see the Wave Factory clients. By default they also open two different ledgers (G01).

## Proposed solution
G13 is fixed in this PR (`state.rs`, three lines, L24 passes with one host in the ledger). G01 and G02 are closed in the follow-up PR for #864, #865 and #866: the adapter's folder and the CLI's default are now one folder (`busfactory_rigyard_admission::host::state_home`), the host id comes from one function in the same place, and the installer applies both patches (L26, L27).

## Alternatives
For G01, keep two ledgers and have the CLI refuse to start a job while the adapter ledger shows full slots. That keeps the folders apart but needs the CLI to read the adapter ledger. For G13, ask the adapter to use the CLI list; I chose the CLI side because the adapter list matches what Wave Factory itself reads.

## Needs a person, a host or a bench turn

- B2 timed lines (T01 latency of a start through the hook, T02 memory pressure): a MERCURY turn. The script would be a `hyperfine` style loop over `wave-factory slot true` in native and patched worlds; I did not write or run it, and the command would be `/Users/rom/workspace/bench-queue.sh run ry14-latency -- <that script>`.
- L06b: a passenger with a writable cgroup v2 subtree (#882), then `hard_858` of RY-06 and test 859 of RY-07 with `RIGYARD_REQUIRE_HARD`.
- S01 and S02: a person with a live Claude Code or Codex session.

## WRAPPER-CHECK

Items in my crate, each with its test:

- `World` (struct) and `World::new`, `with_xdg`: grouping (the fixture state every test reads) and reuse (all tests).
- `Builds`, `builds()`: grouping and reuse (all tests); `bin()`: reuse (23 uses).
- `Outcome`: grouping (code, signal, stdout, stderr vary together), reuse.
- `Sampler`: grouping (stop flag and thread handle); one user, but it owns a background thread, so a function would hold the two fields anyway.
- `Seen`, `Trace`: grouping (counters that vary together per run), `twenty`, `trace`: reuse (2 callers each, native and Rigyard).
- `say_row`, `row`: `row` is the invariant (a FAIL verdict ends the test), `say_row` has 3 callers (L02, L04 and `row`).
- `until`, `settle`, `script`, `oom_kills`, `peak`: reuse (2 or more callers each).
- `both` (programs.rs): reuse (7 callers); `tags` (reduce.rs): reuse (2 callers); `in_use` (session.rs): reuse (3 callers); `limits` (config.rs): reuse (2 callers); `steps`: reuse (native and Rigyard); `cli`, `owner`, `files` (owner.rs): reuse.
- I inlined `lower_to_one`, `build_script_holds_a_slot`, `pid_of`, `reset_log`, `host_triple`, `keep`, `mcp`, `lines`, `records`, `kill` and the one-use consts into their only callers.

No UI in this change, so no contrast figures. No comments in code. Rollback: delete the crate and `docs/rigyard/ry-14`; the one change outside them is three lines in `state.rs` and the `Cargo.lock` entry.
