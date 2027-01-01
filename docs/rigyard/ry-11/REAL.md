# RY-11: the real Offrig client and the real release binary

Ref spdrman/busfactory#863. Evidence kinds as in the EPIC: INSPECTED, TESTED (command plus depot job id), PROPOSED, UNKNOWN.

I took the two things RY-11 had only against my own fake client and ran them against the real v0.11.3 client, built from the pin 37fc3e412b4085fe1c1d673aaec9d5f329b06637 inside a depot passenger with the telemetry keys unset (the RY-03 way), plus the official release archive for the passenger's CPU, checked against its published sha256 before it is unpacked.

Command: `busfactory depot run --project busfactory --profile build --timeout 90m --cache-key ry11real -- sh docs/rigyard/ry-11/run-real.sh all`. The script runs the new tests red first (no binary given, with RIGYARD_REQUIRE_REAL set), then fetches both binaries and runs them again.

- Red: 4 of 5 tests fail because no real binary is given, the fifth is the spy control. Job 01a2c36a-0b3b-773e-9225-cd96916a2ad6 (log in evidence/).
- Green, same job: 5 passed, 0 failed (`tests/real_863.rs`).
- Final run on the head after I inlined the one-caller git setup, `sh docs/rigyard/ry-11/run-real.sh green`, job 01a2c37c-6b90-716f-9780-cc4fb7ae4892 (x86_64): 5 passed, 0 failed, same outputs as above.
- A first run, 01a2c356-7f91-714e-abb3-f25d5c2fe4af (x86_64), got the release pin and telemetry tests green and the two client tests red on a harness slip of mine (the fake client example was not built). Fixed in the script, 3b1a5411.

## Per acceptance line

| Line | Before | Now |
|---|---|---|
| 2, rig removed or unreachable never ends as executed locally | TESTED at rung 3, UNPROVEN for the real client | TESTED with the real client. A rig that is not in its config ends `config_error` (exit 125 from the client, wrapper exit 10, receipt Rejected). A configured local rig whose socket does not exist ends `daemon_unreachable`. In both, the process sampler saw 0 processes carrying the command, a marker file the command would have written is absent, and the sampler control sees 1 process. The argv the adapter builds (`run --rig NAME --json=stream --report-file F --no-daemon --conflict fail -e K=V -- cmd`) is accepted by the real client's parser: the errors come from rig resolution, not from usage. A real removed or unreachable rig on a worker that was up before is still UNPROVEN (needs #879, #882). |
| 4, unpinned or modified binary refused | PASS, pin values of the real release UNKNOWN | PASS, and the values are recorded. The release binary `bin/offrig` of v0.11.3: x86_64-unknown-linux-musl sha256 da0f418f77e09c198a1fbc0f2e14f6298789877f02cf2e7267693b53a7cb2d53 (job 01a2c356-7f91-714e-abb3-f25d5c2fe4af), aarch64-unknown-linux-musl sha256 24c78c94fe8d650c61fc419e4dcf9d851cec881737bf5a45179ae387db400dfd (job 01a2c36a-0b3b-773e-9225-cd96916a2ad6), each archive equal to its published .sha256 (f7ea3ac8... and 4d2f270a...). `Pin::verify` accepts the real binary with version 0.11.3 and its sha, refuses version 0.11.4 (VersionMismatch), a one character different sha (PinMismatch) and a missing file (BinaryMissing). The two macOS archives were not run. |
| Telemetry (EPIC risk) | UNKNOWN for the release binary under the adapter's environment | TESTED: the release binary run under `clean_env()` (DO_NOT_TRACK and OFFRIG_NO_TELEMETRY set) says "Telemetry: disabled (do_not_track)", no anonymous id initialised, while it reports compile-time keys posthog=true, sentry=true. So the release binary would send without the variable and does not with it. I only ran it with the variable set. |
| 1, one admitted command runs on the reserved rig | argv TESTED, run UNPROVEN | unchanged: UNPROVEN for the run half. There is still no worker to run it on (#879, #882: no engine, no user namespaces, read-only cgroup tree in a passenger). |
| 3, no duplicate launch | TESTED at rung 3 | unchanged (rung 3). The settle order race found in review was fixed in #889 (job 01a2c22b-1b15-7207-bff2-7e08f00bbedb, restart_863 15 of 15 green in 01a2c224-8365-75a8-9db7-716906e0c2bf). |
| 5, unsupported combinations | PASS | unchanged, 36 rows. |

## What stays UNPROVEN and what proves it

Lines 1 and 3 against a real worker, and a real rig that disappears under a run: a depot passenger with its own container engine or a service next to it (#879, #882). Until then the simulator and the real client's error paths are the proof there is.

## What RY-11 does not do (review note)

RY-03 rung 2 (#906) found two things and pointed at RY-11 for the fix: an untracked, non-ignored `.env` reaches the rig, and write-back can drop a same-size edit without an error. I did not fix either of them here. INSPECTED at e52deb1e: `Adapter::dispatch` hands Offrig the worktree itself (`--cwd` under the project root), so the staging directory and the deny list of #890 are not in the path and the same `.env` would go to a real rig through Rigyard; and nothing compares output digests from the rig side with what came back, so an attempt can end Finished with an edit missing. Both stay open, and no line of RY-11's acceptance covered them.

## WRAPPER-CHECK

No new fn, struct or const outside tests. In `tests/real_863.rs`: `Spy` (grouping of the stop flag and the thread handle), `spy` and `run_real` (reuse, two callers each), `given`, `sha_of`, `client_home` (reuse, 2 or more callers), the one-caller git setup is inlined into `run_real`.

No UI, so no contrast figures. No benchmark or timed measurement was run.
