# RY-03: prove Offrig on a depot fixture rig

Ref #855, part of #852. This folder holds the three rungs: the simulator, the one-passenger real worker probe and upstream's own tests, and the harness for the two-ended run that waits on the depot.

- `FINDINGS.md`: what I read in source at the pin, two gaps I found, and the list of rejected combinations (`unsupported.csv`).
- `EVIDENCE.md` and `acceptance.csv`: the status of every acceptance line. Nothing is PASS until it ran, and the live lines are UNPROVEN.
- `RUNG-1.md`: what the two-ended run needs from the depot (no machine involved).
- `fixture/`: the tiny Cargo project (pass, fail, slow, output-heavy, identity and file-edit tests, no dependencies).
- `scripts/`: `lib.sh` (the argv guard and the helpers), `classify.py`, `check-streams.py`, the six case scripts, `run-all.sh`, `setup-rig.sh`, `scrub.sh`, `rollback.sh` and `offrig-sim.py` (the fake far end) and `depot-offrig-job.sh` (the job that runs in the depot).
- `tests/`: the harness self-tests (`run.sh`, `sim.sh`, `fixture.sh`). The files under `tests/cases` named `real-*` are the real client's error events from the depot; all the others are synthetic streams written from the type definitions at the pin, not Offrig output.

I ran the self-tests and the Offrig build through the depot, one job at a time. I did not ssh anywhere, install anything on a host or start a worker outside a depot passenger. Rollback is the passengers going away.
