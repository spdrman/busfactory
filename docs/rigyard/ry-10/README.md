# RY-10: trusted execution and workspace isolation (#862)

I built the enforcement as a small library crate, `crates/busfactory-rigyard-trust`, and tested it on fixtures and the simulator. No real Offrig worker ran, so everything about what sits on a rig stays UNPROVEN. Nothing here is a hostile tenant defence, see `threat-model.md`.

Pins: Depot a773aaf17ece85e9f49323e526e1b73f50576d1f, Offrig v0.11.3 37fc3e412b4085fe1c1d673aaec9d5f329b06637.

## Acceptance

| # | Line | Status | Evidence |
| --- | --- | --- | --- |
| 1 | No canary on the rig, in logs, in receipts, in snapshots | **FAIL for bare Offrig** on one class (rung 2, real worker: an untracked, non-ignored `.env` reaches the rig and the stream; the ssh key, the netrc and the git remote token do not). Logs, receipts, journal, cache and preserve files: TESTED on the simulator. Rigyard's dispatch does not have the protected path: it hands Offrig the worktree itself (`dispatch.rs`, `--cwd`), so the same `.env` would reach the rig through Rigyard. The staging directory and deny list of #890 are built and not wired (INSPECTED) | canary matrix C rows, job 01a2c0be-c613-70d2-9a5b-2273fad887a9; RUNG-2.md of RY-03, job 01a2c368-dd11-75c9-bf8d-bd44c587ab9a |
| 2 | Every symlink escape refused in sync and write-back | **PASS** for the shapes run at rung 2 (three outward links not synced, remote-made outward links not written back), and for my code on fixtures. Outside-to-inside and links in the middle of a path were not run | S rows, same job; RUNG-2.md |
| 3 | Spoofed grant or identity rejected, cross-user cancel and log read fail | TESTED, **PASS** at library level. No CLI or MCP surface calls the gate yet (RY-11) | I rows, same job |
| 4 | Cache of project A never used by B, tamper detected | TESTED, **PASS** for the new cache. Depot's own volumes are a gap (INSPECTED), not fixed here | K rows, same job |
| 5 | Two dirty lanes never meet, conflicting write-back refused with both versions kept | **PASS** at rung 2 (two lanes at once, conflict gives exit 124 `writeback_conflict`, local file kept, remote version stays in the sandbox while it lives) and on fixtures | L rows, same job; RUNG-2.md |
| 6 | Threat model lists residual risks | **PASS**, `threat-model.md` (14 residual risks) | the document |

In the CSV the label "registry auth token" is written "registry credential", because the host's push protection reads the first wording as a leaked npm token (it is only a label, no value is in the file).

Files: `acceptance.csv`, `canary-matrix.csv` (243 rows, all PASS, one per assertion), `mutations.csv`, `threat-model.md`, `mutations/mutations.py`.

## Jobs (all through the depot, project busfactory, profile unit-test)

| What | Job | Result |
| --- | --- | --- |
| Red run, stubs with `todo!()` (commit f03ab577) | 01a2c0a7-87b6-7398-91c5-14721ce28202 | 30 tests, 0 passed, 30 failed |
| Green run, first implementation (e2c0fb26) | 01a2c0ae-229f-72fd-82e4-d1160ba9ed97 | 30 passed |
| Mutation run 1 (20 mutations) | 01a2c0b2-25db-70e9-b1bd-0e9ad13ce87a | 20 of 20 caught |
| Green run after the hardening commits | 01a2c0be-c613-70d2-9a5b-2273fad887a9 | 32 passed, 243 MATRIX lines PASS |
| Mutation run 2 (27 mutations) | 01a2c0c1-5d84-7716-9cbe-2cdd5f1288b8 | 26 of 27 caught, M22 survived |
| Lane tests, then M22 applied | 01a2c0c6-4451-75b4-980f-c86bc15aa570 | 8 lane tests pass, with M22 the new L70 fails (caught) |
| Workspace guard (testkit `workspace`) | 01a2c0ca-a6ae-72c4-8d52-1a81f4625e31 | 17 workspace guard tests pass, including every_crate_forbids_unsafe_code and msrv_is_pinned_to_1_89 |

The head commit differs from the green run only in the lane name of test L70 (commit "make the lane project test reach the project check"), re-run in the lane job above. The other 31 tests were not re-run on the final head.

Command: `cargo test --locked -p busfactory-rigyard-trust --no-fail-fast -- --nocapture --test-threads=1`.

## What the tests are

- Canary matrix: invented secret strings (env token, npm, AWS shaped, git URL, ssh key, dotenv, argv, URL dependency, log line) are planted in a client tree, the environment, argv and logs. After every job a byte scan plus `grep -rFl` runs over the rig directory, logs, journal files, cache and preserve directories, and finds none. The rig is a simulator (`SimRig`), not Offrig.
- Mutations: `mutations/mutations.py` removes one protection at a time and checks the named tests fail. It edits only the copy the job runs on.
- Red first: the red run above was before any implementation existed.

## Findings (folded in here, no new issue)

- Depot cache volumes are keyed by fleet and principal, not project, with no integrity check (`crates/busfactory-depot-core/src/cache.rs` at a773aaf).
- Depot `owned()` answers NotFound or PermissionDenied, so a passenger id can be probed (`crates/busfactory-depot/src/coordinator.rs` line 275).
- Offrig alone syncs an untracked, non-ignored `.env`. The control is Rigyard's allow-list in front of it.
- My first base64 matcher only caught one alignment, I found that by reading Offrig's `extract_secret_patterns` (`crates/offrigd/src/secret_scan.rs`) and fixed it.

## WRAPPER-CHECK

| Item | Reason |
| --- | --- |
| `mac::tag`, `mac::same`, `mac::hex` | reuse (authority, cache, redact) |
| `Authority`, `Gate`, `Cache`, `Lanes`, `Policy`, `Redactor` | invariant (each enforces a rule callers could skip) |
| `Grant`, `SealedGrant`, `Trusted`, `Caller` | grouping and contract (what travels between authority and gate) |
| `Scope` (cache) | grouping (project and principal vary together) |
| `Lane` | grouping (name, dirs and ports per lane) |
| `Staged`, `Entry`, `Kind` | conversion (tree on disk to digests) |
| `Change`, `Applied` | contract (the write-back input and output) |
| `Sent` | grouping (submitted job, staged tree, env) |
| `Refusal` | contract (one error type, thiserror) |
| `stage::escapes`, `stage::resolve` | reuse (sync and write-back) |
| `authority::worker_proof` | reuse (coordinator and the far end) |
| `writeback::state` | reuse (the conflict check and the preserved copies both compare states) |

## Needs a person or a host

- Rig lines (1, and the rig half of 5): a real Offrig worker with the canary tree, RY-03 rung 1 or 2, telemetry off. The depot cannot host a two ended rig today. Exact ask: a host that can run offrigd with a worker (or a depot profile that can), then run `export` of the staged tree through Offrig and scan the worker filesystem.
- No benchmark was run or needed. No UI, so no contrast numbers apply.
