# RY-03 rung 2: a real worker, driven by the pinned client library

Kinds: INSPECTED (read at the pin), TESTED (I ran it, depot job id given), PROPOSED, UNKNOWN. Pins: Depot `a773aaf17ece85e9f49323e526e1b73f50576d1f`, Offrig v0.11.3 `37fc3e412b4085fe1c1d673aaec9d5f329b06637`. Everything here ran through the depot, one job at a time, nothing timed, telemetry and the update notifier off.

## What this rung is, and what it is not

The tests in `rung2/ry03_rung2.rs` are added to the pin's own `tests/integration` target by `scripts/rung2-job.sh` (a patch I carry, nothing is sent upstream). They use the same fake provider upstream's own tests use: the pinned client library (`execute_run_core`, sync, write-back) talks to a real `offrigd` worker that runs in the same passenger. A recording sink captures the events a `--json=stream` run would be built from, in order.

It is not an SSH rig and not a container: the client and the worker share one host, one kernel and one hostname. So nothing here proves a destination on a different machine (line 1), a network drop, or a killed SSH master. Those need rung 1 (busfactory #879, #882, #874, all still open).

Jobs: 01a2c357-53e3-7604-be32-aad8a8debd4f (first run, the compile and probes, one test of mine failed on a wrong assumption, see "In-process abort"), 01a2c368-dd11-75c9-bf8d-bd44c587ab9a (final run of the head commit: 13 passed twice on /tmp, same-size probe on /dev/shm, upstream write-back repeats). The compile of the second attempt (01a2c35d-5076-758e-b78b-19b535c50f33) failed with a borrow error in my test file and was fixed. Filtered logs are in `evidence/rung2-depot-*.log`.

## Results

| id | what I did | observed (TESTED) |
|---|---|---|
| exit codes | `cargo test` pass and fail in the sandbox, `false`, `exit 7`, `exit 124` to `127` | 0, 101, 1, 7, 124, 125, 126, 127 come back unchanged as the run's exit code; stdout carries "1 passed" and "1 failed". A remote `exit 124` is an ordinary `ok exit=124` with no error code, a write-back conflict is `err exit=124 code=writeback_conflict`, so the error code is what tells them apart |
| stream order | 200 alternating stdout and stderr lines | each stream is byte exact; event order is sync, run_started, io, then write-back; across the two streams only chunk level interleaving survives (first events `S R o o e e o e o o e e`), so the exact interleaving of stdout against stderr is not kept |
| large output | `seq 1 1000000` (6,888,896 bytes) | byte exact in 430 to 440 chunks |
| bad UTF-8 | `printf '\377\376ok\n'` | the sink gets the raw bytes ff fe 6f 6b 0a; this path leaves `report.stdout` empty, so lossy handling was not exercised here |
| sync classes | dirty tracked file, untracked file, ignored file, untracked `.env`, `target/` | tracked (dirty content) and untracked files arrive, the untracked non-ignored `.env` arrives, the ignored file and `target/` do not, `.git` arrives |
| write-back | remote edits, creates, a delete of an untracked file, an edit of an ignored file, an edit under `target/` | edits, the create and the `.env` edit come back, the delete of the untracked file deletes it locally, the ignored file and `target/` do not come back |
| conflict | remote and local both edit `a.txt` during the run, policy fail, keep-local, overwrite | fail: exit 124, code `writeback_conflict`, local content kept, the remote version still sits in the sandbox; keep-local: exit 0, local kept, conflict listed; overwrite: remote wins |
| before start | worker binary missing | exit 125, code `worker_sidecar_error`, no event, the marker file the command would write does not exist |
| client killed mid run | the client runs as its own process and gets SIGKILL while the command sleeps | the command is gone within 6 s and never reached its last line; its parent process was `offrigd`, its working directory was the sandbox and not the client's worktree |
| client killed during write-back | the same, killed as soon as the command is done, 5 runs, 100 MB output file | first 10 runs (01a2c368): nothing written back, no partial file, no leftover, `a.txt` untouched. In review 5 of 20 review reruns (01a2c3ae-59e5-76d7-839a-d3f45b50f357: 1 of 5, 01a2c3b3-4587-7229-a908-e062d0d5ab73: 4 of 15) left a hidden staging file `.offrig-writeback-stage.<pid>.<n>` in the client's worktree; nothing was written back and `a.txt` was untouched in all 20. So a kill at the wrong moment leaves a file behind, and the test fails when it happens |
| in-process abort | the run future is dropped mid run (no process dies) | the command runs to the end. So an abort inside one process is not a disconnect, and Rigyard's wrapper has to own a process it can kill, which is the RY-09 design |
| local execution detector | the same marker script run on the client | parent is the test binary, not `offrigd`, so a local run would be seen |
| canaries | planted ssh key and netrc outside the worktree, a token in `.git/config`, a `.env`, outward symlinks | ssh and netrc canaries never reach the rig or the stream; the `.git/config` token is gone from the remote URL; the **untracked `.env` canary arrives on the rig and in the stream** |
| symlinks | outward links (absolute file, relative file, directory) in the worktree; outward links made by the remote command, and an inward link replaced by an outward one | none of the three outward links is synced, none of the remote-made outward links is written back, the inward link stays as it was, the outside file is unchanged |
| two lanes | two worktrees, dirty `a.txt` in each, run at the same time | each sees only its own content and its own sandbox, nothing made in one shows up in the other |

## Findings

### Write-back silently drops a same-size edit made right after the sync

#### What was expected
A remote edit comes back after the run, whatever the exit code. Upstream's own test `daemon_writeback_m3::writeback_mutations_nonzero_exit...` says so (`a-v1` becomes `a-v2`).

#### What actually happened
The worker decides a file is unchanged when size and mtime (seconds and nanoseconds) equal the recorded sync state, and only then skips hashing (INSPECTED, `crates/offrigd/src/sync.rs:736-742` at the pin). A file rewritten with the same number of bytes inside one kernel timestamp tick of the sync keeps the old mtime and the edit is not written back, with no error. TESTED on kernel 6.12 in six passes over two jobs: my probe lost 3 of 120 same-size immediate edits on overlayfs and 4 of 60 on tmpfs, and 0 of 180 for each of the other two variants (the edit 50 ms later, or one byte longer). Upstream's own test, run alone ten times per batch at the pin, failed 3 of 10 (job 01a2c357-53e3-7604-be32-aad8a8debd4f) and 8 of 10 (job 01a2c368-dd11-75c9-bf8d-bd44c587ab9a), and passed 20 of 20 when I made the edited content one byte longer (the same test file with `a-v2` replaced by `a-v22`, job 01a2c368-dd11-75c9-bf8d-bd44c587ab9a). Two things I wrote earlier were wrong: the failure is not about overlayfs (tmpfs loses edits too), and the earlier `TMPDIR` on tmpfs run proved nothing, because that test makes its directory with `SocketTempDir`, which uses `/tmp` and ignores `TMPDIR` (INSPECTED, `tests/common/mod.rs:226`).

#### Proposed solution
Rigyard must not treat write-back as proof that a remote edit arrived. A receipt has to list the outputs by digest from the rig side and compare them with what came back. Neither RY-11 nor RY-12 built that, so it is still open. The test stays in my harness as the detector, and the note for upstream (a courtesy, not sent) says: compare size, mtime and ctime or always hash small files.

#### Alternatives
Skip the upstream test (rejected, it found a real loss). Wait for upstream (the EPIC says nothing waits for it).

### An untracked file that is not ignored reaches the rig

#### What was expected
No canary on the rig (RY-10 line 1).

#### What actually happened
A `.env` with a canary, untracked and not in `.gitignore`, was synced and read by the remote command. The ssh key and the netrc in the home directory did not move, and the token in the `.git/config` remote URL was removed on the way. TESTED, rung 2.

#### Proposed solution
Hand Offrig a per-lane staging directory with only the staged entries and run the secret location deny list first (built in #890; Rigyard's dispatch does not use it yet and hands Offrig the worktree itself, so this is still open after RY-11).

#### Alternatives
Ask users to ignore their `.env` (rejected, an agent will not remember).

## Not tried

A real SSH transport, a container engine, a different host, a killed SSH master, a network drop, a daemon-mode run over a rig, the `offrig run --json=stream` encoding itself (the sink events are what it is built from), the release binaries, any timed measurement.
