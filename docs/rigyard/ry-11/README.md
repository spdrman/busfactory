# RY-11: dispatch of an admitted job to Offrig

Builds on #889 (RY-09), so it merges together with #889, #891 (RY-05) and #890 (RY-10). The branch carries a merge of the RY-05 and RY-10 heads on top of the RY-09 head, and those files are not part of this change: the journal crate and its docs (RY-04), the admission crate and its docs (RY-05), the trust crate and its docs (RY-10) and the RY-09 crate base.

## What this adds

- `crates/busfactory-rigyard-offrig/src/dispatch.rs`: the adapter. It takes an admitted job and either rejects it before launch with a named reason or starts `rigyard-wrap dispatch`, which starts the pinned Offrig client.
- `src/bin/rigyard-wrap.rs`: a strict `dispatch` subcommand (rig, pin, directory, clean environment), plus a one line fix of the deadline classification (see the findings).
- `src/store.rs`: `Store::adopt`, so a kill between the journal intent and the handle row no longer strands a job.
- `examples/argv_offrig.rs`: a fake Offrig that records every argv, every environment name and its process group, and plays a far end.
- `tests/*_863.rs`, `tests/lab863/`, `tests/fixtures863/`: 59 tests that belong to this change.
- `mutations/run.py`: 18 one line mutations of the adapter and the wrapper, each run against the tests that should catch it.

## The client call

```
offrig run --rig R --json=stream --report-file <work>/<attempt>/report.json --no-daemon --conflict fail -e RIGYARD_ATTEMPT_ID=<id> [-e K=V ...] -- <argv>
```

stdin is closed, the wrapper has its own process group, the environment is an allow list plus `OFFRIG_NO_TELEMETRY=1` and `DO_NOT_TRACK=1`, there is no shim and no daemon. A failed rig is never swapped for another one and an unknown attempt is never retried (the journal refuses a second attempt while one is held).

## Files

- EVIDENCE.md: per acceptance line, what ran at which rung, what stays UNPROVEN, findings, WRAPPER-CHECK.
- acceptance.csv: the same, one row per line.
- rejected-combinations.csv: 37 rows (19 from the adapter and the wrapper, 18 argv shapes the RY-09 guard closes), each with the test that covers it. `paths_863` checks the file against the closed lists in the code.
- evidence/: depot logs (red, red2, red3, first implementation, green with captured output, mutation runs).
