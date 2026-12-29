# Swarm retirement: runbook and rollback

**Not scheduled and not to be run on the live fleet from this ticket.** The decision is to defer ([decision.md](decision.md)). This page is the procedure for the day the decision changes, and its way back. Starting it on a real fleet is a step only I take.

What "rehearsed" means here: `crates/busfactory-depot/tests/retire_869.rs` builds a fleet from fixtures (a config file written into a scratch folder, two buses on the fake backend, a journal filled by real submissions through the coordinator), walks the steps below in this order and checks each one. The step ids of the test and of [runbook-steps.csv](runbook-steps.csv) have to be the same list, or the test fails. The run is in [README.md](README.md) with its job id and log.

What it does not mean: the fake backend has no Docker. No service, label, volume, image or secret of a real Swarm was created or removed, and no real coordinator process was stopped. Those parts are in "Not rehearsed" below and are UNPROVEN.

## Before you start

- Every blocker in [decision.md](decision.md) is cleared and the record has been read again.
- The fleet's users know the day. Queued work at step R3 is cancelled, and its owners have to submit it again on the new side.
- A backup of the state folder exists and its drill passes (`busfactory depot backup-status`).

## Retire

| Step | What to do | How you know it worked | If you stop here |
|---|---|---|---|
| R1 | Count the trips by state in the journal and write the numbers down | The counts are on paper before anything changes | Stop here and nothing has changed |
| R2 | Put every bus into maintenance without --now (busfactory depot yard maintain BUS --why "Swarm retirement") | Passengers that ride keep riding, queued ones stay queued, and a new submission queues and does not start | Undo with B3 alone, no restart needed |
| R3 | Let the riding passengers finish, then cancel what is still queued and tell its owners | No trip is in a live state: every one is succeeded, failed, cancelled or another end state | Undo with B3 alone; the cancelled passengers have to be submitted again |
| R4 | Stop the coordinator and take the sha256 of journal.sqlite | The process is gone and the hash is written down | Start the coordinator again (B1) |
| R5 | Copy journal.sqlite (and its -wal and -shm files if they are there) into an archive folder | The copy has the same sha256 | Delete nothing; start the coordinator again (B1) |
| R6 | Import the copy into a separate Rigyard archive journal | Passengers in equals jobs out, nothing is refused, nothing is held as unknown, and the check of the archive is empty | The archive is a new file; drop it and nothing else changed |
| R7 | Take the hashes again | The Depot journal, its copy and the Depot config file have the hashes they had | From here on new work goes to Rigyard; Swarm stays installed and stopped |

The Depot has no switch that refuses new submissions. Draining every bus is the closest thing: a new passenger is accepted, queues and never starts. So R3 has a manual part, and a client that submits between R3 and R4 leaves a queued passenger behind. The import reports such a trip (it gets a job and no attempt) and the passenger has to be submitted again by its owner.

R5 copies the `-wal` and `-shm` files too when they exist. The journal runs in WAL mode, and a copy of the main file alone can miss the last commits if the coordinator did not stop cleanly.

After R7 nothing of Swarm has been removed: the services, images, volumes and the journal are all still there, stopped. That is the point of the order. The way back needs them.

## Rollback

| Step | What to do | How you know it worked | If it does not |
|---|---|---|---|
| B1 | Check that the journal still says version 100, then start the coordinator on the untouched state folder | It opens the journal without a complaint | If it refuses, restore the R5 copy next to it as described in the runbook and start again |
| B2 | List the passengers | Every passenger reads back in the state it was left in at R3 | A difference means the journal was written after R4: stop and compare with the R5 copy |
| B3 | Check every bus back in (busfactory depot bus check-in BUS) | The buses are in placement again | None, this is the undo of R2 |
| B4 | Submit one small passenger | It starts on a bus and succeeds | If it queues, read the reason from busfactory depot queue |
| B5 | If Swarm is retired a second time later, run R4 to R6 again on the same archive | The import takes only the passengers it has not seen | None |

Limits of the way back:

- Work that ran on Rigyard between R7 and B1 does not flow back into the Depot journal. Nothing exports it. It stays readable in the Rigyard journal.
- Passengers cancelled at R3 are cancelled for good. They are submitted again, not resumed.
- A retirement given up at R2 or R3, before the coordinator stops, needs B3 only. The test `a_retirement_given_up_after_the_drain_needs_no_restart_869` covers that: the queued passenger starts as soon as the buses are back.

## Not rehearsed

UNPROVEN, each for the same reason: the fixture fleet has no container engine, and this ticket does not touch a running Swarm.

- Stopping the real coordinator unit and making sure it does not come back by itself.
- What a drained real bus does with its label and its guard service.
- Leftover services, work volumes (issue 823 is about exactly these), cache volumes, images and secrets after the stop.
- A journal written by the live coordinator: the import was run on fixture journals only, at schema version 100. A newer version is refused by the import with a message, which is tested in RY-04.
- Clients on other machines that still point at the coordinator. They get a transport error (exit 202), not a hint. A hint would be part of stage S3 of the RY-16 plan.

Removing anything (code, images, volumes, the Swarm itself) is not a step of this runbook. It comes after, as its own piece of work, and only I start it.
