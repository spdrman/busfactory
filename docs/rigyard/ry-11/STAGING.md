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
- Not fixed: `apply` writes its temporary files (`.<name>.rigyard-<pid>-<n>`) inside the worktree for the atomic rename, so a SIGKILL of Rigyard itself between the temp write and the rename can leave one there. UNPROVEN, no test covers it.
- Not fixed: the staged copy has no `.git`, so what a real Offrig does with a project root without `.git` is UNKNOWN. Empty directories are not staged.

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

## Verdicts

See the PR description. Everything that ran is rung 3 (the fake client). A real Offrig worker does not exist in the depot (#879, #882).
