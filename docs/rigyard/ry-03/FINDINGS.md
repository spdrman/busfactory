# RY-03 findings from source (INSPECTED)

Every line here is INSPECTED: I read it at Offrig v0.11.3, `37fc3e412b4085fe1c1d673aaec9d5f329b06637`, and linked it at that commit. None of it is TESTED unless the evidence file says so. Depot is pinned at `a773aaf17ece85e9f49323e526e1b73f50576d1f`.

## What I can already show from source

| id | statement | permalink |
|---|---|---|
| I01 | The exit code contract: 124 write-back conflict, 126 and 127 remote command not executable or not found, everything else Offrig-side is 125, signals pass through. The remote command's own exit code is passed through unchanged, so a remote command that exits 124 to 127 has the same number as an Offrig failure. Only the JSON error field tells them apart. | [error.rs:55-95](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/error.rs#L55-L95) |
| I02 | Stream events are `sync_complete`, `run_start`, `stdout`, `stderr`, `oom_event`, `writeback_complete`, `run_complete` and `error`. `run_complete` carries the whole report (exit_code, signal, rig, sandbox, sync, writeback, telemetry, error). | [mod.rs:166-215](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/telemetry/mod.rs#L166-L215) |
| I03 | A client disconnect during a run kills the remote command and aborts write-back; a worker stream error aborts with an Offrig error; a closed substream without a complete frame is a protocol error. | [runner.rs:2135-2150](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/runner.rs#L2135-L2150) and [runner.rs:2283-2289](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/runner.rs#L2283-L2289) |
| I04 | The worker kills the command's process group when its handle drops before the child exits. Whether that happens when the SSH transport dies (and not only when the client disconnects cleanly) is UNKNOWN until tested. | [worker.rs:78-110](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrigd/src/worker.rs#L78-L110) |
| I05 | The SSH provider runs OpenSSH with BatchMode, ClearAllForwardings, ConnectTimeout, ServerAliveInterval 15 and ServerAliveCountMax 3, and a ControlMaster with ControlPersist. The master process outlives one run, so "kill the SSH transport" means killing the master, and a silent network drop is noticed after about 45 seconds at best. | [ssh.rs:386-415](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/provider/ssh.rs#L386-L415) and [ssh.rs:31-32](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/provider/ssh.rs#L31-L32) |
| I06 | Source builds compile no PostHog or Sentry key, so product telemetry reports `not_configured`. Official release binaries get the keys at build time. | [build.rs:125-160](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/build.rs#L125-L160) and [consent.rs:354-420](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/product_telemetry/consent.rs#L354-L420) |
| I07 | Opt-out switches: `OFFRIG_NO_TELEMETRY`, `OFFRIG_TELEMETRY=0`, `DO_NOT_TRACK=1`, `[telemetry] enabled = false`. `DO_NOT_TRACK` is a hard veto. The README documents `OFFRIG_TELEMETRY=0`, the code also reads `OFFRIG_NO_TELEMETRY`. | [consent.rs:13-20](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/product_telemetry/consent.rs#L13-L20) |
| I08 | The update notifier is a separate network path with its own opt-out `OFFRIG_NO_UPDATE_NOTIFIER`. | [notify.rs:26](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/update/notify.rs#L26) |
| I09 | `offrig _loopback -- <cmd>` is a hidden subcommand that spawns an `offrigd` worker on the client and runs the command there. It is a host execution path inside the client binary, separate from the shim fallback the issue baseline names. A normal `offrig run --rig NAME` does not reach it. | [loopback.rs:62-80](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/loopback.rs#L62-L80), [mod.rs:470-480](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/cli/mod.rs#L470-L480) and [mod.rs:1406-1416](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/cli/mod.rs#L1406-L1416) |
| I10 | The shim's host fallback is `exec_local_command`, called from seven places, all inside the shim. | [shim.rs:1187](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/shim.rs#L1187) |
| I11 | `/target`, `node_modules`, `.venv` and `.turbo` are remote-only by default: never pushed, never pulled back. A Cargo build therefore leaves no `target` directory on the client, which the harness uses as one more zero-local-execution check. Gitignored files only sync when listed under `[sync].include`. | [sync-and-write-back.mdx](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/site/src/content/docs/docs/concepts/sync-and-write-back.mdx) |
| I12 | Port forwards bind loopback only, and `--tty` conflicts with `--no-tty`, `--isolated` with `--recreate`. | [tunnels.rs:44-70](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/tunnels.rs#L44-L70) and [mod.rs:100-112](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/cli/mod.rs#L100-L112) |
| I13 | The `ssh` provider needs no pre-installed remote service: the client injects `offrigd` into a container on a Docker or Podman socket the SSH user can reach. | [ssh.mdx](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/site/src/content/docs/docs/providers/ssh.mdx) |
| I14 | Release archives carry `bin/offrig`, `libexec/offrigd-linux-x86_64`, `libexec/offrigd-linux-aarch64` and `libexec/offrigd.sha256`; the installer checks the archive against its `.sha256` file. | [install.sh](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/install.sh) |
| I15 | Doc drift: ADR 0023 says MSRV 1.88, the workspace says 1.95. I use 1.95 as the truth. | [Cargo.toml](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/Cargo.toml) |

## Gaps and defects I found along the way

### The hidden `_loopback` subcommand is a local execution path (I09)

## What was expected
The issue baseline says a direct `offrig run` has no host execution path and the only host helper lives in the shim.

## What actually happened
The client binary also ships `offrig _loopback -- <cmd>`, which starts a local worker and runs the command on the client. It is not on the `run` path, but it is reachable by anyone who builds an argv from the user's text.

## Proposed solution
Rigyard never builds an argv by concatenation. The adapter allow-lists exactly `run --rig <name> --json=stream --report-file <path> [--no-daemon] [--conflict fail] [-e KEY=VALUE]... -- <command>`. The harness guard in `scripts/lib.sh` does that today and `tests/guard.cases` proves 5 accepted and 22 rejected argv shapes through the depot (job 01a2c03c-3c20-7280-aada-bc14c0081125).

## Alternatives
Ask upstream to gate `_loopback` behind a build feature. Out of scope here (no upstream issue), and the allow-list is needed anyway.

### Exit codes 124 to 127 are ambiguous without the JSON terminal event (I01)

## What was expected
The issue asks that an Offrig failure is distinguishable from a remote command that itself exits 124 to 127.

## What actually happened
By source, the process exit code alone cannot do that. The terminal event's `error` field can. UNKNOWN until run: whether every Offrig-side failure reaches the stream as an `error` event or an error-carrying `run_complete`, including a killed SSH master.

## Proposed solution
`scripts/classify.py` classifies a run as REMOTE_EXIT, WRITEBACK_CONFLICT, OFFRIG_ERROR, NO_TERMINAL_EVENT, EXIT_MISMATCH or ORDER_VIOLATION, and treats a missing terminal event as an ambiguous outcome that is never a success. Sixteen canned streams (synthetic, written from the types above, not real output) prove it through the depot.

## Alternatives
Parse stderr text. Rejected: it is free text, not a contract.

## Unsupported combinations for RY-11

See `unsupported.csv`. Each row is a rejected case: the harness guard refuses it, and RY-11 should refuse it too until a test shows otherwise.
