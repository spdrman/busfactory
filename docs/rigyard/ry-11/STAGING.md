# RY-11 staging wiring (Ref #863 and #862)

Dispatch used to hand the client the worktree itself. It now hands it a staged copy, and a new write-back step brings the copy's changes back by digest.

## What changed

- `Adapter::dispatch` stages the worktree under `work/<attempt>/stage` with the trust crate's `stage::stage` (allow-list, deny list, secret scan, symlink check), copies it with `stage::materialize`, writes the manifest to `work/<attempt>/staged.json` and starts the client in the copy. A refusal ends the attempt as Rejected with the new reason `staging_refused`, before any client run.
- `Adapter::write_back` needs a Finished attempt, reads the manifest, compares the copy to it with `writeback::diff` (by digest, never by size or timestamp) and hands the changes to `writeback::apply`, which refuses denied paths and links that leave the worktree and keeps both versions on a conflict.
- `Adapter.policy` is the operator's allow-list. With no `allow_paths` nothing is staged.

## What stage.rs and writeback.rs lacked

- `stage` only built a manifest. Nothing wrote a directory from it, so there was nothing to hand to a client. Added `materialize` (copies each entry and refuses a file whose digest changed after the scan).
- `Staged`, `Entry` and `Kind` were not serializable, so a restarted Rigyard could not find the base of an attempt. They now derive serde, and the manifest is a file.
- `apply` took a list of changes but nothing produced one from a directory. Added `diff`, which also skips Offrig's own `.offrig-writeback-stage.*` leftovers so they never travel into the worktree.
- Not fixed: `apply` writes its temporary files (`.<name>.rigyard-<pid>-<n>`) inside the worktree for the atomic rename, so a SIGKILL of Rigyard itself between the temp write and the rename can leave one there. It's untracked and not ignored, so `git add -A` would commit it; its content is rig output that already passed the scan, so it's mess, not a leak. Worse: `apply` renames one file at a time, so a kill or a rename error after the first rename leaves a half-applied write-back with no record of it. A temp can only live outside the worktree on the same filesystem, because rename can't cross one: the work dir when its device matches the worktree's, else the repository's git dir, plus a sweep of stale temp names at the next write-back. PROPOSED, UNPROVEN, no test covers it.
- The staged copy has no `.git`. Read in the pinned source (`WorktreeLayout::discover` in crates/offrig/src/sync/mod.rs at 37fc3e4): Offrig takes the nearest folder above its cwd that has a `.git` as the project root, and only treats the cwd as a standalone non-git worktree when there is none. So a work dir under any repository (a dotfiles repo in the home folder, a work dir inside the project) would make Offrig sync that repository instead of the copy. Dispatch now refuses with `staging_refused` when a folder above the copy holds a `.git`. Without one, a tool that needs git on the rig (`git status`, `git describe`, a build script that reads the repo, a verification step that runs git) finds no repository: UNPROVEN until a real worker runs, and a fresh `git init` in the copy is PROPOSED (write-back would then have to skip `.git`). Empty directories are not staged.

## Existing tests that changed, and why

- `dispatch_863` (`the_client_gets_a_clean_environment...`) and `unsupported_863` (`a_working_directory_inside_the_workspace...`) asserted that the client's cwd is the worktree. They now assert the staged directory. That assertion was the bug.
- `lab863` gives the adapter an allow-all policy (`**`, the deny list still applies), and `ran_on_the_client` looks in the staged directories too, since a local run now lands there. `pilot_867` counts local effects through the same helper.
- `paths_863` reads `staging_863.rs` as one more source, and `rejected-combinations.csv` has a row for `staging_refused` (19 adapter rows, 37 in all).

## WRAPPER-CHECK

- `stage::materialize`: conversion (manifest to directory) and invariant (digest check).
- `writeback::diff`: conversion (directory to `Change` list).
- serde derives on `Staged`, `Entry`, `Kind`: contract (the manifest is persisted).
- `Adapter::write_back`: invariant (settled attempts only, manifest required, policy applied).
- `Adapter.policy`: contract (the deny list and allow-list need an owner).
- `Unsupported::StagingRefused`, `Error::Trust`, `Error::NotSettled`: contract, conversion, invariant.
- `Plan.relative` replaces `Plan.cwd`, same field count.
- Test and fixture items: `local_effect_files` (reuse, 2 callers), `copy_tree` (recursive), `leave_offrig_stage` (reuse, 2 callers), `put`, `below`, `synced`, `staged`, `entries`, `lab` (reuse).

## Review (security seat)

Two holes I found and fixed, red first (red 56610ff0, job 01a2c3fb-1019-70be-9e37-ba2b1174cbec, 2 of 9 staging tests failing; fix da858453):

- A link that climbs out of the worktree and comes back in, like `../root/.env` or more `..` than the path is deep followed by the worktree's own path, resolved inside the worktree and was staged as is. In the copy under `work/<attempt>/stage` the same target points somewhere else, the second one straight back at the real worktree's `.env`. `escapes` now also refuses a target whose `..` goes above the worktree at any point.
- A `.git` above the copy (see above), refused now.

New tests besides those two: every deny-listed location by case and depth (14 of them, plus names with a dash and a newline), a file that changes, appears or is swapped for a link after the scan, and for write-back a conflict with both versions kept, a user edit the rig did not touch, a delete plus a rename plus a mode change, and the size limit. With the deny list switched off (a mutant in the same job) the two deny tests fail, so they bite.

Not covered, said plainly: a hard link to a file outside the worktree is staged like any file and only the content scan stands in the way (refusing hard links would break pnpm stores); names the deny list doesn't know, like `prod.env`, `secrets.env`, a bare `credentials`, `.yarnrc.yml` or `kubeconfig`, pass when the allow-list lets them (adding `**/*.env` and `**/credentials` is PROPOSED); write-back limits bytes but not the number of files.

## Verdicts

Everything that ran is rung 3 (the fake client). A real Offrig worker does not exist in the depot (#879, #882).

- #862 line 1, no canary on the rig: PASS at rung 3 for Rigyard as built, UNPROVEN against a real worker.
- #855 line 6, same-size edit: FAIL for a real worker (INSPECTED). The loss happens on the rig: at write-back the worker skips a file whose size and mtime equal the stat it took after writing it (offrigd sync.rs L741-L744, recorded in `build_recorded_state`), so the edit never reaches the staged copy, and the digest compare of the copy against the manifest has nothing to see. The rung 3 test shows something narrower: an edit that did arrive in the copy with its size and timestamp kept is still written back, so Rigyard doesn't add a second loss of its own. What could close the gap, none of it done: end the remote command with a touch of every file in the sandbox so the worker has to hash each one, or have the wrapper print rig side digests and compare them to the copy, marking the attempt incomplete on a mismatch.
- #861, kill in write-back: PASS at rung 3, the leftover lands in the copy and is never written back, and a killed client is never written back at all. UNPROVEN with the real client.
- #863 lines 1 and 3: TESTED at rung 3, UNPROVEN with a real worker.
