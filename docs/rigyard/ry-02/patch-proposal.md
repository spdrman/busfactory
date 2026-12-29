# RY-02 patch proposal: a default-off admission step in `in_slot`

Status: PROPOSED, with a real patch file beside this text (`wave-factory-admit.patch`). The file is TESTED only for applying cleanly at the pin (one depot job, below). It is not compiled and its behaviour is not run: that is RY-07, which applies the file, builds it and runs the tests. Nothing is filed anywhere, and nothing waits for upstream: Rigyard carries the file itself. Pin: Wave Factory `709816c`. Every statement about today's code is INSPECTED with a permalink, every statement about behaviour at run time is UNPROVEN.

## Short answer

No existing seam is enough, so I propose one. The only hook Wave Factory has is the kept wrapper, and it runs after the native wait: [src/machine/slot.rs:56-60](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/slot.rs#L56-L60) builds the program as `kept wrapper + compiler`, [src/machine/slot.rs:187-199](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/slot.rs#L187-L199) then waits for a native slot and only then starts that program in [src/machine/slot.rs:245-253](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/slot.rs#L245-L253). Rigyard as the user's previous wrapper would therefore hold a native slot while it waits for Rigyard, which is what the EPIC contract forbids.

## The patch file

`wave-factory-admit.patch` is a `git diff` against `709816c`: 2 files, 58 insertions, 4 deletions (`machine/slot.rs` and `machine/runtime.rs`). It has no comments, as the rest of this repository.

| claim | label | evidence |
|---|---|---|
| the two input files are the pinned blobs | TESTED | depot passenger `01a2c04a-0800-70e8-8b67-def74402f7ea`: `git hash-object` gave `bb9be1ca` (slot.rs) and `ad8a0cba` (runtime.rs), the same ids as the `index` lines of the patch |
| `git apply --check` accepts the file at the pin | TESTED | same passenger, exit 0, output in `apply-check.txt` |
| it compiles, the existing suite stays green, T-A1 to T-A12 | UNPROVEN | RY-07 |
| the extra failed open in `say_left` (one more key to look for in the runtime folder, on every protected command, also with the variable unset) changes nothing visible | UNPROVEN | RY-07 test T-A1 compares output and folder listing |

The command that ran in the passenger, from the worktree root: `busfactory depot run --project busfactory --profile unit-test --timeout 20m --cache-key ry-02-apply-check -- sh -c '<script>'`. The script copies the two pinned files of `pin-709816c/` (committed here as the fixture with a `.pinned` suffix so the repository hook does not format them, upstream licence MIT or Apache-2.0) to a temp folder outside any repository, under their real names and runs `git apply --check -v` and `git apply --stat` there.

## The seams I looked at

| seam | nested calls | exit codes and signals | stderr notes | native slot held while waiting | verdict |
|---|---|---|---|---|---|
| S-A admission step in `in_slot`, before the native wait | the bypass at [src/machine/slot.rs:187-190](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/slot.rs#L187-L190) runs first, so a subtree is admitted once | the wait is before `child::run`, so exit mapping at [src/machine/slot.rs:292-298](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/slot.rs#L292-L298) is untouched | can use the same `note` function as [src/machine/slot.rs:191-195](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/slot.rs#L191-L195) | no | **proposed** |
| S-B prefix the `run` strings of gate and precheck steps | a cargo step admitted as one unit, then each of its programs asks again, so capacity one deadlocks | exit code of the step passes through | none for the user | the gate lock is held | rejected: the gate compares steps by their `run` text at [src/gate.rs:53-63](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/gate.rs#L53-L63) and records it at [src/steps/run.rs:80-86](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/steps/run.rs#L80-L86), so a prefix makes main's steps look lost and run twice |
| S-C seam in `supervise::run` before the spawn | same double asking for cargo steps | exit and signals are handled right there ([src/supervise.rs:43-130](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/supervise.rs#L43-L130)) | none | gate, release or device lock already held (it takes `lock` as an argument) | not for phase one: only reaches steps, not the per-program calls; kept as the only candidate for non-cargo steps (U13) |
| S-D shell prefix (`shell`) waits before `bash -c` | the whole command is one unit | exec by `bash`, no wrapper left behind | none | no | rejected: the source says a whole-command wait runs into the host's ten-minute command limit ([src/machine/slot.rs:1-3](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/slot.rs#L1-L3)), and `machine protect` refuses a second prefix ([src/machine/claude.rs:148-158](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/claude.rs#L148-L158)) |
| S-E Rigyard as the kept RUSTC_WRAPPER or runner | covered by the same bypass | passes through | free text | **yes**: it runs inside the slot | interim fallback only, labelled as breaking the EPIC contract |
| S-F a new key in `machine.toml` | n/a | n/a | n/a | n/a | rejected: the file is read with `deny_unknown_fields` ([src/machine/settings.rs:25-27](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/settings.rs#L25-L27)), so an older binary calls the whole file broken, falls back to defaults and counts every project as protected ([src/machine/settings.rs:54-67](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/settings.rs#L54-L67), [src/machine/settings.rs:75-86](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/settings.rs#L75-L86)) |

## The change

One environment variable, `WAVE_FACTORY_ADMIT`, read in `in_slot` between the nested-bypass check and the native wait. It follows the naming of the existing `WAVE_FACTORY_SLOT`, `WAVE_FACTORY_PROJECT` and `WAVE_FACTORY_AGENT`.

- **Unset or empty:** nothing changes. No new file, no new process, no new syscall that matters, same bytes on stdout, stderr and in the runtime folder, same exit code. The existing suite is the proof and a new test (T-A1) lists the runtime folder before and after.
- **Set:** the value is the absolute path of a program, no arguments, the same shape cargo wants for a wrapper ([src/machine/runtime.rs:15-17](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/runtime.rs#L15-L17) says why).
- **Where it is not read:** questions to rustc ([src/machine/slot.rs:48-54](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/slot.rs#L48-L54)), `cargo run` ([src/machine/slot.rs:62-73](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/slot.rs#L62-L73)) and anything below a slot ([src/machine/slot.rs:187-190](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/slot.rs#L187-L190)). They never get this far.

Sketch of the call site, nothing else changes in the function:

```rust
fn in_slot(words: &[OsString], what: String, tests: Option<Program>) -> Res<u8> {
    if std::env::var_os(INSIDE).is_some() {
        return become_program(words);
    }
    let note = if tests.is_some() { note_once } else { note_later };
    let _lease = match std::env::var_os(ADMIT).filter(|path| !path.is_empty()) {
        Some(path) => Some(admit(&path, &what, note)?),
        None => None,
    };
    match wait(&what, note) {
        Ok(lock) => {
            runtime::forget(NO_QUEUE);
            run_in(words, &what, tests, lock)
        }
        Err(e) => {
            note(NO_QUEUE, &format!("compilers and tests do not wait for each other here: {e}"));
            become_program(words)
        }
    }
}
```

The sketch hides the body of the new branch. The patch file has it inline, because it has one caller.

### The handshake

1. `in_slot` starts `$WAVE_FACTORY_ADMIT` as a child with three pipes: stdin is the lease, stdout is the answer, stderr is inherited. The environment the child gets is the slot's own plus `WAVE_FACTORY_ADMIT_KIND=compile|test` and `WAVE_FACTORY_ADMIT_WHAT=<what>`, where `what` is the same text the native holder file carries ([src/machine/slot.rs:212-221](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/slot.rs#L212-L221)).
2. While it waits, `in_slot` runs the same parent watch as the native wait ([src/machine/slot.rs:300-308](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/slot.rs#L300-L308)), so a compiler whose cargo has gone does not keep a place in Rigyard's line. A killed slot needs no death signal for the child: its end of the lease pipe closes with it, and the child ends on the end of file (item 4).
3. The child writes lines on stdout. `note <text>` is passed to `note(key, text)` under a new key (`ADMISSION`, which `say_left` also says later), so cargo's replay of compiler output works as it does for the native notes ([src/machine/runtime.rs:66-79](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/runtime.rs#L66-L79)). `granted` ends the wait.
4. The slot keeps the write end of the lease pipe until `in_slot` returns. When the program has ended, or the slot process is killed, the kernel closes it, the child sees end of file on stdin and releases. That is the same trick the native queue relies on with flock: a killed holder frees its place ([src/machine/queue.rs:1-3](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/queue.rs#L1-L3)).
5. Only after `granted` does the native wait start. A job never holds a native slot while it waits for Rigyard.
6. If the child exits before `granted`: exit 75 means refused, `in_slot` prints the last `note` and ends with 75 without starting the program; any other status or a missing answer is a broken setup, exit 2 (the code the CLI already uses for that, [src/cli.rs:20](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/cli.rs#L20)). **Neither falls through to the native fail-open path** at [src/machine/slot.rs:201-209](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/slot.rs#L201-L209). RY-07 settles this with T-A3 and T-A4 (U11).

### What `unset` means for older binaries that share `machine.toml`

The patch adds no key and writes nothing. `machine.toml` is byte for byte what it was, so an older binary reads it as before. An older binary also ignores the variable, so it runs natively and **Rigyard does not manage that host**. That is a silent bypass, not a crash. Rigyard therefore has to check the binary's version before it counts a host as managed, and has to notice a native holder it never admitted (U14). Rigyard keeps its own settings in its own file and only reads `memory_gb`, `slots` and `reserve_gb` from `machine.toml`.

### Where the variable comes from

`shell` builds the child environment from the session and adds only the project and wrapper variables ([src/machine/enter.rs:84-115](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/enter.rs#L84-L115)). Rigyard can put `WAVE_FACTORY_ADMIT` into the `env` table of the project's settings file next to the prefix. The editor keeps every other byte of that file ([src/machine/claude.rs:1-3](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/claude.rs#L1-L3), upstream test [tests/machine/protect.rs:43](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/tests/cli/machine/protect.rs#L43)), so this does not touch `CLAUDE_CODE_SHELL_PREFIX`. Whether the host passes that table to every command is U01 and U02.

## Red tests the patch needs (PROPOSED, none written, none run)

| id | what it checks |
|---|---|
| T-A1 | variable unset: existing slot and queue suites unchanged, runtime folder listing identical before and after |
| T-A2 | fake admit grants after a pause: order is admit start, granted, native slot file, program start; the lease closes after the program ends |
| T-A3 | fake admit answers 75 with a note: the program never starts, no native slot file appears, the note is shown once, exit 75 |
| T-A4 | fake admit crashes or does not exist: exit 2, no unmanaged run |
| T-A5 | `WAVE_FACTORY_SLOT` set: the admit program is never started |
| T-A6 | `rustc -vV` and `cargo run`: the admit program is never started |
| T-A7 | slot killed with SIGKILL after granted: the fake admit sees end of file and releases |
| T-A8 | SIGTERM during the admission wait: exit as the native wait does, the child is gone |
| T-A9 | parent dies during the admission wait: exit 128+SIGTERM as at [src/machine/slot.rs:305](https://github.com/georgwinter89-cloud/wave-factory/blob/709816c7d34da9d44b962ac74896719bfb0a7aa1/crates/wave-factory/src/machine/slot.rs#L305) |
| T-A10 | a test program run with and without the variable (fake admit that grants at once): same stdout, stderr and exit code |
| T-A11 | the test record is still written (the variable does not move `testlog::begin`) |
| T-A12 | `machine.toml` bytes identical before and after a run with the variable set |

## Not covered by this patch

Gate and precheck steps that are not cargo (node, Playwright, scripts) never reach `in_slot` (matrix row G03). The only way to admit them is S-C, and I have not found a form that keeps the recorded `run` text unchanged and also avoids double admission for cargo steps. Those steps stay outside admission, and RY-12 lists the path as rejected by name with the reason, which is a finished state and holds nothing back (U13).

## Filing

Not filed anywhere. The issue text says no pull request, push, issue or comment on any Wave Factory repository, and I kept to that. Offering the patch upstream is a courtesy that stays with the owner, and nothing here or in RY-07 waits for it. At every later pin move Rigyard re-checks that the file applies (U08). The draft macOS proposal on the upstream repository is a proposal only and nothing here depends on it (U10).
