# RY-03: prove Offrig on a spare Linux machine

Ref #855, part of #852. This folder holds everything for the proof that needs no machine, and the harness for the part that does.

- `FINDINGS.md`: what I read in source at the pin, two gaps I found, and the list of rejected combinations (`unsupported.csv`).
- `EVIDENCE.md` and `acceptance.csv`: the status of every acceptance line. Nothing is PASS until it ran, and the live lines are UNPROVEN.
- `MACHINE.md`: what the live run needs and how to roll it back.
- `fixture/`: the tiny Cargo project (pass, fail, slow, output-heavy, identity and file-edit tests, no dependencies).
- `scripts/`: `lib.sh` (the argv guard and the helpers), `classify.py`, `check-streams.py`, the six case scripts, `run-all.sh`, `setup-rig.sh`, `scrub.sh`, `rollback.sh` and `depot-offrig-job.sh` (the job that runs in the depot).
- `tests/`: the harness self-tests (`run.sh`, `fixture.sh`). The files under `tests/cases` are synthetic streams written from the type definitions at the pin. None of them is real Offrig output.

I ran the self-tests and the Offrig build through the depot, one job at a time. I did not ssh anywhere, install anything on any host or start a worker.
