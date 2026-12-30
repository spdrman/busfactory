# RY-17: the Swarm retirement decision

Decision: defer

Gate S: UNPROVEN

Recorded on #869 as the decision of this ticket.

By the rule of #852 the decision on this ticket is the review panel's, and it is in force as written here. The ticket closes on this record. Removing Swarm code, images or a running Swarm is no part of it: each of those stays a separate step that only I start, none is scheduled, and nothing in the EPIC waits for one.

Made on 2026-12-29 by the ten-seat review panel of #852 (release manager, scheduler engineer, security reviewer, product voice, skeptic for irreversible actions, evidence auditor, developer-experience lead, upstream maintainer, SRE, estimator). I did not make this call and I did not sign it. It is the panel's reading of [parity.csv](parity.csv) and of the rehearsal in [runbook.md](runbook.md). Nothing was removed, stopped or torn down, and nothing in this folder does that.

## What the decision says

Swarm is not retired now, and it is not kept for good either. The Depot with its Swarm backend stays the way my builds and tests run, exactly as it is today, until the conditions under "Remaining blockers" are met. Then this record is read again. Removing Swarm code, images or a running Swarm stays a separate step that only I start.

There are two counts in this file and they count different things.

Seats on the whole question, ten seats: 1 retire, 8 defer, 1 keep.

Rows by decision, 28 rows: 21 defer, 5 retire, 2 keep.

The first is the ten seats voting once on "what happens to Swarm now". The second is how many of the 28 workflows in the table ended on each word, where every row had its own vote of ten seats (the Votes column). So "1, 8, 1" and "5, 21, 2" do not contradict each other: one adds up to ten seats, the other to 28 rows.

## The evidence it rests on

- **Parity is not there.** The counts are on their own line under this list. Every PASS is for one local Linux host (one depot passenger, see RY-13). The first version of this record leaned on the jobs of earlier tickets without running them again. For the second reading I ran the tests behind every PASS row again through the depot, on main `8995fb0a` plus the test commit of this change, one job per earlier ticket (RY-04, RY-05, RY-13). The jobs, commands and counts are in [reruns.csv](reruns.csv), and a row is PASS only if its job there has no failure. What I did not run again is said in the row and under "What stays UNPROVEN". The thing I use the Depot for every day is the other half: several machines, images, caches, disk seats, the bench host. That half is FAIL or UNPROVEN in every row (W07 to W13, W16, W21, W27, W28).
- **The remote path has never met a real worker.** Gate R's real worker lines are UNPROVEN because a depot passenger cannot host a two-ended Offrig rig (issue 882, and 879 next to it). What ran is a simulator and a fake Offrig (RY-03, RY-09, RY-11).
- **The functional line of gate F is UNPROVEN.** RY-15 (#867) ran its functional pilot after the first version of this record and closed with that verdict: the local half is PASS, the remote half is UNPROVEN because the far end was the rung 3 fake and no real Offrig worker can ride the depot (issues 879 and 882). Its timed rows T01 to T12 never ran and are UNPROVEN, they belong to the last phase of the EPIC (B3 to B5). See [the RY-15 record](../ry-15/README.md). Gate S cannot pass without the functional line of F, whatever else is true. The deferral does not wait for the timed rows: a missing number is a reason to defer, never a reason to retire, and B6 reads this record again once the numbers exist.
- **The fleet is growing, not shrinking.** My own rule since 2026-12-26 sends every build and test of every repository through `busfactory depot`. Issues 873 to 877, 879, 882, 886 and 900 ask for more from the Depot, and 894 wants the coordinator on a router. Retiring the backend under that would cut the branch I sit on.
- **The way out and the way back both work on a fixture fleet.** The runbook (drain, settle, stop, copy, import, verify) and the rollback (start again, compare, check in, run one passenger) ran against a fleet built by the fixtures on the fake backend. The Depot journal, its copy and the config file kept their hashes. So deferring costs nothing in readiness: when the conditions are met, the steps are known. The job ids are in [README.md](README.md).
- **The migration page is tested as written.** Every Depot action has a line, every Rigyard word in it answers, and the first job and the way back run as the page says.

Parity, 28 rows: 8 PASS, 13 FAIL, 7 UNPROVEN.

INSPECTED at the pin: the Swarm backend is [swarm.rs](https://github.com/spdrman/busfactory/blob/a773aaf17ece85e9f49323e526e1b73f50576d1f/crates/busfactory-depot/src/swarm.rs) with `impl Backend for SwarmBackend` at [line 1720](https://github.com/spdrman/busfactory/blob/a773aaf17ece85e9f49323e526e1b73f50576d1f/crates/busfactory-depot/src/swarm.rs#L1720). RY-01's map flags 304 of 1108 public items as retire items that exist because of Swarm. They all stay.

## Per workflow

Votes are retire / defer / keep out of ten seats. "Retire" on a row means: when Swarm goes, this goes with it and nothing has to replace it. "Defer" means it cannot go before its blocker in the table is cleared. "Keep" means it stays whatever happens to Swarm. No row is acted on now. The evidence and the blocker of each row are in [parity.csv](parity.csv).

| Id | Workflow | Parity | Decision | Votes | Alternative 1 | Alternative 2 |
|---|---|---|---|---|---|---|
| W01 | Queue a command, follow it, read its state, output and exit code | PASS | defer | 1/8/1 | Retire the Swarm path for single host users now and keep it for the fleet | Keep both for good and let people pick per command |
| W02 | Stop a job and run it again by hand | PASS | defer | 1/8/1 | Retire once RY-15 counts zero duplicates | Keep the Depot retry because it reuses the passenger id |
| W03 | Run again by itself when the fleet ended the job | FAIL | retire | 6/3/1 | Carry a retry that only fires on a proven infrastructure failure | Keep it Depot only until a real worker shows how often the fleet ends a job |
| W04 | Priorities, a queue timeout, and a queue that says why a job waits | PASS | defer | 1/8/1 | Retire the Depot queue for projects that run on one host | Keep the Depot order (priority then submission) as a Rigyard policy option |
| W05 | Reserve CPUs and memory and never start past them | PASS | defer | 1/8/1 | Retire for local work, since Rigyard holds a lowered limit and the Depot does not (RY-01 finding) | Port the host wide limit counter back into the Depot and keep it |
| W06 | Named resource profiles and what the queue learns per class | FAIL | defer | 2/7/1 | Drop profiles and let scripts pass numbers | Read the Depot profile table from the old config file, read only |
| W07 | Disk budget of a bus and the heavy seats | FAIL | defer | 1/8/1 | Model disk as one more device in the ledger | Leave disk to the host and refuse nothing |
| W08 | Place work on a fleet of several machines | UNPROVEN | defer | 0/9/1 | Retire the Swarm path the day one real worker passes gate R | Keep Swarm for good as the container provider behind Offrig |
| W09 | Pick the CPU architecture, or take whichever bus is free | UNPROVEN | defer | 0/9/1 | Add --platform to rigyard and call it parity from the ledger tests | Keep one fleet per architecture |
| W10 | Labels a bus must carry, and a bus kept for one label (bench only) | UNPROVEN | defer | 0/8/2 | Fix 822 in the Depot and stop there | Give the bench host its own tiny queue outside both products |
| W11 | Reserve GPUs and run on a GPU image | FAIL | defer | 0/7/3 | Keep GPU work on Swarm for good and never port it | Run GPU jobs as local Rigyard jobs on the GPU host only |
| W12 | Run in an approved image with a known toolchain | FAIL | defer | 0/8/2 | Make the host toolchain the contract and drop images | Keep the Depot images and point an Offrig container rig at them |
| W13 | Send the worktree, and more worktrees next to it, to where the job runs | UNPROVEN | defer | 0/9/1 | Call local in place execution parity and retire the upload path | Keep the Depot luggage format as the Offrig input |
| W14 | Hand variables to the command and keep secrets out of the record | UNPROVEN | defer | 1/8/1 | Inherit the caller environment for local jobs and say so | Port --env as it is |
| W15 | Save files of a job and fetch them later | FAIL | retire | 6/3/1 | Carry parcels as an Offrig write back target | Keep a parcel store as its own small service |
| W16 | Keep the build cache of one key together, per pull request too | UNPROVEN | defer | 0/9/1 | Drop cache keys and trust sccache | Keep the Depot cache volumes behind an Offrig container rig |
| W17 | A work volume per trip, removed when the trip settles | FAIL | retire | 7/2/1 | Fix 823 now in the Swarm backend, since retirement is deferred | Carry volumes as a Rigyard concept |
| W18 | Tell the open busfactory session about a job | FAIL | keep | 1/3/6 | Drop it, since the MCP tools answer the same question | Move it into the busfactory binary and out of both schedulers |
| W19 | Run, reload, restart, move and fail over the coordinator | FAIL | retire | 6/3/1 | Keep a coordinator and make Rigyard a client of it (issue 894 asks for the dispatcher on a router) | Carry state move and config set now |
| W20 | Back the journal up, drill the restore, and say what is overdue | FAIL | defer | 0/8/2 | Copy the two files with any backup tool and document that | Carry the three commands as they are |
| W21 | Check buses in and out, give them roles, and park one for maintenance | FAIL | defer | 0/8/2 | Treat a host limit of 0 slots as maintenance | Keep the roster as the fleet inventory for both products |
| W22 | Guard service, pressure probes, disk timing and the lab host | FAIL | retire | 7/2/1 | Carry the guard as the host agent of Rigyard | Keep only disk-probe as a doctor check |
| W23 | Read what happened: the audit trail and the periodic report | PASS | defer | 2/7/1 | Retire the Depot report once the import has run on a real journal | Keep one report that reads both journals |
| W24 | Drive it from an MCP client | PASS | defer | 1/8/1 | Retire the depot_ tools at the S5 step of the RY-16 plan | Keep both name sets for good |
| W25 | Watch the queue on a screen | PASS | defer | 2/7/1 | Retire the Depot screen first, as the cheapest visible step | One screen with a tab per product |
| W26 | Keep the history of finished work | PASS | keep | 0/2/8 | Drop the history and start clean | Keep the Depot journal readable by a small viewer instead of importing |
| W27 | Benchmarks on the bench host, one at a time, with the rest paused | FAIL | defer | 0/7/3 | Leave benchmarks outside both products for good (the queue script) | Build the quiet host receipt into Rigyard first and move benchmarks there |
| W28 | Point a client at a fleet, with a token, over TLS | UNPROVEN | defer | 0/9/1 | One user, one machine, no tokens | Keep the Depot client config as the Rigyard remote config |

The count of these rows by decision is the second line under "What the decision says". It counts rows, not seats.

## What happens to the defects

Deferring changes the answer RY-01 gave for the Swarm-only defects. "It retires with Swarm" is no longer a reason to leave one open, because Swarm is not going anywhere soon.

| Issue | What it is | With this decision |
|---|---|---|
| 822 | the bench label does not keep ordinary jobs off the bench host | Stays open as a Depot defect. The label check exists at the pin (INSPECTED in [issues-822-823.md](../ry-01/issues-822-823.md)). One job at a time per host and the quiet host receipt exist in neither product, and they block W10 and W27. The timed phase of the EPIC runs on this host, so it is worth fixing in the Depot now. |
| 823 | work volumes stuck on a 409 | Stays open and has to be fixed in the Swarm backend (name the holder, remove the leftover container, try again), since W17 is only retired on the day Swarm goes. The rule that carries over to Rigyard (name the holder of a leftover, count it as stuck after a bounded number of passes) is written in RY-01 and not tested. UNPROVEN. |
| 872 | a forced cancel keeps the CPUs reserved when the machine is down | Depot defect, stays open. Rigyard's answer to the same moment is the quarantine of an unknown attempt (RY-09), which holds the reservation on purpose until somebody resolves it. |
| 886, 900 | the heavy seats hold MARS back, a passenger runs out of disk | Depot defects on the disk seats, stay open. Rigyard has no disk accounting at all (W07), so retirement would not fix them, it would lose the feature. |
| 873 to 877 | Vulkan driver, own images, secrets, luggage, cache volumes | Requests to the Depot from my run scripts (878). They stay Depot work. Each one is also a row Rigyard fails or cannot prove (W11, W12, W14, W13, W16). |
| 879, 882 | a passenger cannot start a service or an engine next to it | Depot gaps that hold gate R and the hard limit lines of gate L. They are the first two blockers below. |
| 894 | the coordinator on a router | Has to be decided before any removal: it treats the coordinator as the part that stays (see the second alternative). |

I looked for other Swarm-only defects in the open issues on 2026-12-29 and found none beyond these.

## Alternatives

1. **Retire in two cuts.** Local work on one host moves to Rigyard now, and Swarm stays for the fleet only. The product voice wanted this. The panel said no for now: Rigyard has run on one passenger, with thirteen named gaps and no proven hard limit (RY-14), and two queues on one machine that do not know of each other is the over-admission this EPIC exists to stop. It becomes the natural first cut once gate L has its timed line.
2. **Keep Swarm for good, behind Rigyard.** Rigyard admission in front, the Swarm backend as the place where containers run, instead of Offrig. The SRE voted for it. The panel said not now: the architecture contract of the EPIC says no Swarm dependency and no second remote transport. It is written down as the fallback if the real worker lines of gate R never pass, and issue 894 points the same way.

## What the panel disagreed about

- **Whether "defer" lets gate S pass.** The release manager read the gate text ("PASS means the decision is ready to act on") as: a recorded defer with a rehearsed runbook is ready. The evidence auditor refused: S needs the functional line of F and parity, and neither is there. The auditor's reading won 8 to 2, so S is UNPROVEN and not FAIL either, because nothing measured speaks against retiring later.
- **A date.** The release manager wanted a date for the next reading. The estimator and the skeptic said a date turns into a wait or into a rubber stamp. The record names conditions and no date.
- **Retire rows under a defer decision.** The skeptic wanted every row at defer. The scheduler engineer argued that five rows (W03, W15, W17, W19, W22) have no reason to survive and that saying so now stops anybody from porting them. That won 7 to 3, with the note that W19 depends on issue 894.
- **Fixing 823 in code that may go away.** The estimator called it wasted work. The SRE answered that the leak is on the fleet today. No vote, it is the owner's backlog, and the table above just says the excuse is gone.
- **How much the fixture rehearsal proves.** The auditor and the SRE agree it proves the journal steps and nothing about Docker: services, labels, volumes, images and secrets of a real Swarm were not touched by the fake backend. Those steps are listed in the runbook as not rehearsed.

## What stays UNPROVEN

Written down so nobody reads a PASS wider than it is.

- Everything on more than one machine: W08, W09, W13, W16, W28, and the bench host rule in W10. No real Offrig worker has run (issues 879 and 882).
- W14: the allow list is tested, the CLI cannot reach it.
- The RY-10 jobs those rows cite were not run again for this record. The rows are UNPROVEN with or without them, so a rerun would change no verdict.
- The Depot side of every row ("existing Depot tests, not rerun here") is INSPECTED. It is the system I run every day and no verdict of this table rests on those tests.
- The RY-14 passenger named in W01 and the 20 client dump of RY-08 named in W05 were not run again. Each row has its own rerun job, the extra evidence is only quoted.
- The runbook and the rollback beyond the fixture fleet: what Docker does on a real Swarm, and a journal of the live fleet.
- The timed rows T01 to T12 of RY-15 and the whole phase B1 to B6. No timed run was made for this ticket and none is waited for.
- A real client session on the MCP tools (W24 is PASS for scripted sessions only).
- `rigyard run --priority` end to end. W04 is PASS on the ledger's priority order (`priority_goes_before_the_size_class_and_the_turn_857` in the RY-05 rerun); the flag's way into the ledger is INSPECTED in the CLI, no CLI test passes it.

## Remaining blockers

All of these before the decision can become "retire". None of them is waited for by this ticket.

1. Gate R with a real worker: issues 879 and 882, then the UNPROVEN lines of RY-03, RY-09 and RY-11.
2. The functional line of gate F at PASS. RY-15 (#867) recorded it UNPROVEN: zero duplicates, leaks, false passes and unsafe fallbacks for the two candidate arms against fixtures, and nothing against a real worker.
3. Every row at FAIL or UNPROVEN with the decision defer has either a tested equivalent or a written drop: W06 to W14, W16, W20, W21, W27, W28.
4. A `rigyard journal import` command. RY-16 names it and the library call behind it is tested, but nobody can run it from a shell today.
5. One import and one rehearsal against a copy of the live fleet's journal and config. Today's rehearsal is fixture only.
6. Issue 894 decided.
7. The old-name counter of RY-16 stage S3 at zero over its window on the machines I run. S3 is a plan today.
8. The timed phase re-read (B6 in the EPIC): if the numbers contradict this record, it is amended there.
