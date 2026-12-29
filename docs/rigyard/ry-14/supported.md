# RY-14: supported versions and gaps

I list here what the L suite ran against, and what it did not. A row is a fact about one run (depot passenger 01a2c1c0-0b6b-723f-88e2-2517e53304ee, `evidence/depot-run-5.log`), not a promise about other hosts.

## Supported versions

| What | Version | Kind | Where it comes from |
|---|---|---|---|
| Wave Factory | pin 709816c7d34da9d44b962ac74896719bfb0a7aa1 (github.com/georgwinter89-cloud/wave-factory), native build sha256 cc823739ada60e3a81d1a0b458ce8a5e5b7864fb519c538604e5f8681e8871da | TESTED | `evidence/depot-run-5.log`, `versions` block (the same hashes in runs 3 and 4) |
| Wave Factory, patched | sha256 f0e38af9632b12e03837f6bfb53891045b066be80aa36623a497cef339a39f56, built from the pin with both patches | TESTED | same |
| admission patch | wave-factory-admit.patch sha256 88fdd02c1cc447b7b9df1a3028b7bc25ce3a3249b0892cfc155b4b15cc88889b | TESTED | same |
| queue feed patch | wave-factory-queue-feed.patch sha256 f06bfca362ef9121114f5be252d8bf01f07fc0e3203224fed79db2d254f1251a | TESTED | same |
| Rigyard | this PR, after the merge of #899 (main e52deb1e0456de38cd324c68a4cb2be01e01d111) | TESTED | depot jobs 01a2c366-4dd2-757a-ae81-94b7aff8baae and 01a2c376-c71b-71b3-8614-cab903cca798 (`ry-12/evidence/gaps-*.log`) |
| Kernel | Linux 7.0.14-linuxkit aarch64 | TESTED | same |
| systemd | none (no /run/systemd/system) | TESTED | same |
| cgroup | cgroup2 mounted read only at /sys/fs/cgroup, uid 10001 | TESTED | same |
| Toolchain | rustc 1.99.1 (58cf8f9c3 2026-10-13), no cargo-nextest, 8 cpus | TESTED | same |
| Any other Wave Factory commit | not supported: `rigyard-wf install` refuses it (S03) | TESTED | RY-14 S03 |
| Hosts with hard limits (writable cgroup v2 subtree, systemd) | nothing proven | UNPROVEN | #882 |
| Other kernels, other CPUs (x86_64), macOS | nothing proven | UNKNOWN | no run |

## What the suite proves

31 lines PASS, none is a named gap, 5 are UNPROVEN (L06b, T01, T02, S01, S02). `matrix.csv` has the native result, the Rigyard result, the verdict and the evidence of each of the 36 lines.

## Gaps

- G01 (closed): the CLI and the adapter used two state folders by default. Both now take the folder from `busfactory_rigyard_admission::host::state_home` (`$XDG_STATE_HOME/rigyard`), and L26 shows one ledger (the adapter's holder registry and the viewer feed moved to the same folder). State an earlier build left in `rigyard/wf` is refused with a message naming both folders, never silently dropped (`tests/upgrade_866.rs`).
- G02 (closed): `rigyard-wf install` now applies the admission patch and then the queue feed patch, so an installed build shows Rigyard waiters (L27, and `wf_859` `the_installed_build_lists_a_rigyard_waiter_in_the_machine_view_866`).
- G03: admission is per compiler or test program, never per command. A plain command in a protected shell is not queued, in either world (L22).
- G04: build script programs are not slotted, in either world (L16; U03 of RY-02).
- G05: native Wave Factory starts a waiter beside a holder after a standstill without CPU use; under a Rigyard owner the waiter ends with exit 75 after `RIGYARD_WF_WAIT_SECS` (900 by default) and nothing starts (L20). This is a deliberate difference.
- G06: native Wave Factory started a waiter while one job ran and the limit was one, after a reduction (L03), and in one run started a second client of a protected project beside the holder within 2 s (L10). I recorded both and did not find the cause in the pin. Rigyard held the limit in both.
- G07: hard limits (kill by memory limit, attribution of an OOM kill to one job, memory protection of the agent cgroup tree) are UNPROVEN: the passengers have no writable cgroup v2 tree (L06b, #882). The refusal path without them is proven (L06a, exit 226).
- G08: the OOM counter check (L05) reads the host wide `oom_kill` line of /proc/vmstat before and after the 20 client run: it moved by 0. It cannot say which job a kill belonged to; that needs G07.
- G09: git hooks and anything that starts a compiler outside a protected project are not admitted (named by RY-02, not tested here).
- G10: cargo-nextest is not on the passenger. The test records of a wave (L12) come from `cargo test`, which writes the same records.
- G11: the sessions of L24 are scripted (a JSON-RPC session written by hand). A real Claude Code or Codex session is UNPROVEN (S01, S02).
- G12: the timed lines, latency of a start and memory pressure under load, are UNPROVEN until the B2 phase (T01, T02).
- G13: the CLI took its host id from /etc/machine-id or boot_id, the adapter from machine-id, dbus machine-id or the host name. Pointed at one ledger they made two hosts, and a CLI job did not see the Wave Factory clients. I changed the CLI to the adapter's list in `crates/busfactory-rigyard-cli/src/state.rs` (a file of #896) and L24 passes with one host in the ledger.
- G14: a device hold takes one slot in the ledger (the admission crate refuses a request with zero slots), so with `slots = 1` a command inside a hold waits behind it (RY-12, pinned by a test). Native holds no slot for a device. Not changed here.

## Not claimed

- Parity on any host but the one above, and on any commit of Wave Factory but the pin.
- Anything about speed, latency or memory use under pressure.
- That a hard limit holds, on any host.
- That a real agent session behaves like the scripted ones.
- That Rigyard is safe to switch on for a person's machine: this suite runs fixture projects in temporary folders only.
