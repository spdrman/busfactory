# RY-10 threat model

This is a threat model for one operator who runs many coding sessions against shared build rigs. It is not a hostile tenant model. Everything below says what I checked, how (INSPECTED, TESTED, PROPOSED, UNKNOWN) and what is left.

## What I defend against

1. A credential leaving the developer's machine by accident: an `.env` that gets synced, a token pasted into a source file, an env variable forwarded because it was on a wide allow-list, a token on a command line.
2. A returned change from a rig that writes outside the workspace, through a link, or into a place that holds credentials.
3. One user (or one session) acting on another one's job: cancel, log read, a job body that names somebody else.
4. One project's cache poisoning another one, and a cache entry that was edited on disk.
5. Two dirty lanes of one project seeing each other's files, ports or temp data, and a write-back overwriting an edit the developer made while the job ran.

## What I do not defend against

No hostile tenant. Every session of the operator runs as one OS user on a shared kernel. A person with a shell on the coordinator, the rig or the workspace can read what the process can read. There is no microVM here.

## Controls, with evidence

| Threat | Control (crate busfactory-rigyard-trust) | Evidence kind |
| --- | --- | --- |
| Credential in a synced file | Allow-list only (default policy sends nothing), fixed deny list of secret locations matched without regard to case, scan of every staged file, link target and file name for known values (raw, base64 at three alignments, url-safe base64, hex in both cases) and token shapes; a hit refuses the whole job by path and kind, never the value | TESTED on the simulator (canary matrix) |
| Credential in the environment or argv | Credential-looking names and token-shaped values are refused even on the allow-list; argv and cwd are scanned | TESTED on the simulator |
| Credential in logs, receipts, snapshots | Logs and every free text field of the receipt are redacted before they are stored; journal, logs, cache and preserve files are scanned with a byte scan and with grep | TESTED on the simulator |
| Symlink escape in sync | Every link is resolved by hand, chains and parent segments through links included; absolute targets are always refused; any resolution outside the canonical root refuses the job | TESTED |
| Symlink escape in write-back | Path must be plain (no empty, dot or dot-dot segment), no link component on the client, no passing through a link made in the same batch, no write onto a link, new link targets checked the same way | TESTED |
| Spoofed grant or identity | HMAC sealed grants, issued only on an operator credential, revocable by serial, principal and rig; principal comes from the credential, a mismatch in the job body is refused; worker proof is an HMAC over rig and a nonce the coordinator issued, consumed once | TESTED (library level) |
| Cross-user cancel and log read | Owner or operator only; a missing job and somebody else's job give the same answer | TESTED (library level). The Depot coordinator's own check was INSPECTED, see the residual risks |
| Cache cross-project use and tampering | Entries are keyed by project, principal and input digest, sealed with an HMAC over scope, inputs and content; a failing entry is moved to quarantine and read as an error once | TESTED |
| Lane mixing | One directory tree per lane (mode 0700) with its own tmp, data and a disjoint port block; a lane cannot be claimed twice; a job must use a lane of its own project | TESTED |
| Lost local edits, conflicting write-back | All or nothing apply under an exclusive lock on the workspace; any path that changed since the sync and differs from the remote value refuses the batch and keeps both versions (the whole remote batch is kept) | TESTED on the simulator |

Each control has a negative control: `mutations/mutations.py` removes it and the tests have to fail. Result in README.md.

## Residual risks

1. **The rig side is only partly proven.** At rung 2 a real Offrig worker ran with the canary tree (risk 15 is what it found); no two ended rig ever ran. Every line that says "nothing on the rig" is proven for my allow-list and redaction on the simulator only. Rung 2 looked for the canaries in the sandbox and in the stream, not in the worker's own store, so what a real worker keeps on disk outside the sandbox (snapshots, caches, its own logs) is still UNKNOWN. The depot cannot host a two ended rig today.
2. **Hand-over to Offrig is not built.** My design is to point Offrig at a per-lane staging directory with only the staged entries (PROPOSED, adapter ticket). Offrig alone syncs untracked files that are not ignored, so a `.env` would go. INSPECTED at the Offrig pin: sync scope honours git tracking and `sync.include`, the secret scan reports path and name, never the value.
3. **Check then use.** The crate forbids unsafe code, so no `openat` with `O_NOFOLLOW`. A link swapped between my check and the rename is a race I do not close. Hard links are not detected.
4. **Redaction is value matching.** It knows env values of credential-named variables (8 characters or more) in plain, base64, url-safe base64 and hex. It misses a secret that is split over log chunks, url-encoded, UTF-16, compressed or inside an archive, and values are forgotten on restart. A refusal that names a path lets a caller with a guess test it against another principal's secret on a shared redactor.
5. **Shape detectors will hit test fixtures.** A private key header or a URL with a user and password in a fixture refuses the job. A waiver pinned to path and content digest is PROPOSED, not built.
6. **One coordinator key.** Whoever holds it forges grants, cache entries and nonces. Revocations and the serial counter live in memory: a restart revives revoked grants. Persisting them in the journal is PROPOSED.
7. **Worker proof authenticates a moment**, not the connection, and the worker never authenticates the coordinator.
8. **Depot gaps, INSPECTED at a773aaf.** Cache volumes are keyed by fleet and principal (and arch and key), not by project, and have no integrity check: the cargo registry and sccache volumes are shared by all projects of one principal. Tokens are revoked only by editing the token file. `owned()` answers NotFound or PermissionDenied, so passenger ids can be probed. My cache is separate from these and does not fix them.
9. **Unicode and case.** Secret locations are matched in lower case; Unicode normalisation and ignorable characters in names on a case and normalisation folding filesystem are not handled.
10. **Lane isolation is by convention.** All lanes run as one OS user; mode 0700, `TMPDIR` and ports separate cooperating sessions, they do not stop a hostile one. Lane directories are not wiped between claims.
11. **Not crash atomic.** Write-back renames one file at a time under the lock; a crash in the middle leaves a part applied batch. Temp names carry the process id so a leftover does not block a retry.
12. **No surface yet.** The gate is a library. The CLI and MCP surface (RY-11) must call it; until it does, nothing enforces it. Revoke and purge are library calls, the command line for them is PROPOSED.
13. **Offrig behaviour that bites.** Release binaries send telemetry unless it is turned off; a client crash kills the remote command; RY-03 found the write-back after a non-zero exit test flaky upstream, and its cause is now TESTED (risk 16).
14. **Lines proven by tests I wrote.** The canary matrix is invented text. A secret shape I did not think of is not in it.
15. **An untracked file that is not ignored reaches the rig.** TESTED at rung 2 with a real worker (RY-03 RUNG-2.md): a `.env` was synced and printed by the remote command. Only the staging directory and the deny list of my gate would keep it home, and they are not wired into Rigyard's dispatch: `dispatch.rs` hands Offrig the worktree itself as `--cwd` (INSPECTED at e52deb1e), so through Rigyard the `.env` goes too. RY-11 (#863) closed without that wiring.
16. **Write-back can silently drop a same-size edit** made inside one timestamp tick of the sync (TESTED at rung 2, upstream's own test fails on it). Not a leak, but a lost result: a receipt must not take write-back as proof that an output arrived. No receipt compares output digests yet (RY-11 and RY-12 closed without it), so an attempt that ends Finished can still be missing an edit.
17. **A kept remote version lives in the sandbox.** After a conflict the remote copy is only preserved while the sandbox exists.
