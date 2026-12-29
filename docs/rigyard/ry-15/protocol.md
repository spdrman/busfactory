# RY-15 pilot protocol

Part of #852, work key RY-15 (#867). I commit this file and `protocol.csv` before any pilot run, and the report is checked against them by `tools/rigyard/ry-15/report.py`. Every run prints the sha256 of both files at its start, so a log shows which version it ran against. A change after the first run has to be a new commit that says why, and the report names it.

Evidence kinds stay apart: INSPECTED (read in source at a pin), TESTED (run through the depot, job id given), PROPOSED, UNKNOWN. A threshold in this file is PROPOSED until a run has been checked against it.

## What the functional pilot is

The RY-01 20-client workload, `tools/rigyard/ry-01/trace/workload.json` (sha256 `a4d97302b23bc9bd29ac1cbb1478a068b3525a5101122687d88dddecaf4a38d9`): 20 clients, 10 on project A (3 crates, 1024 MB, 2 3 4 ticks) and 10 on project B (12 crates, 3072 MB, 6 9 12 ticks), 3 jobs each (`check`, `test`, `test-all`), so 60 jobs. All first jobs arrive together, the next job of a client is submitted when its previous one ended. Phases: `two_slots` (limit 2), `one_slot` (limit 1) and `reduce` (limit 2, lowered to 1 after 6 jobs are done). The pilot counts outcomes and states. It measures no time. Order is judged from a sequence of events, never from a clock, and a job's hold is only a way to keep it alive long enough to overlap with others.

Every arm gets the same 60 jobs and the same check on each: a job is a **valid check** when it ran exactly once, exited 0, and left exactly one effect record under its own name.

## Arms

| Arm id | What it is | How it is fed | Rung or pin | Needs a real Offrig worker |
|---|---|---|---|---|
| native-wf | protected native Wave Factory | `wave-factory slot` in two protected fixture projects, 2 slots | pin 709816c, unpatched build | no |
| local-rigyard | local Rigyard | the same commands in the patched build with `rigyard-wf-admit` owning admission (RY-07, RY-14) | pin 709816c plus the carried patch | no |
| offrig-standalone | standalone Offrig | 20 client threads, each calls the pinned client's `run --rig` directly, nothing admits | rung 3, the recording fake client and far end of RY-11 | yes, so UNPROVEN as a real arm |
| rigyard-offrig | Rigyard with Offrig | RY-05 ledger with 2 slots on one host, RY-11 dispatch adapter, wrapper, RY-04 journal | rung 3, same fake | yes, so UNPROVEN as a real arm |
| legacy-depot | legacy Depot | the Depot Coordinator on its fake backend, two one-CPU buses (RY-01 `trace_853`) | Depot a773aaf, golden ledger | no. Swarm itself is not run, the fake backend stands in |

Rung 1 (two-ended, one passenger with a real `offrigd`) cannot run on today's depot (#882), so rung 3 is the highest rung that runs for 20 clients. An arm at rung 3 is TESTED at rung 3 and UNPROVEN as a claim about a real worker. It is reported, never left out.

Same inputs for both Offrig arms: the 60 workload jobs, plus a fixed fault set of 3 submissions (a rig that was removed, a rig whose daemon is unreachable, a rig that is not in the rig list). They must end rejected or failed with nothing executed anywhere. They count as submissions.

## Counts per arm and phase

submissions (every attempt, retries and refusals included), admitted, refused, finished, failed, unknown, valid checks out of submitted workload jobs, the highest number of children alive at once (from the event log, cross-checked by sampling `/proc`), the limit in force, starts over the limit in force, and the ledger values at rest (active reservations, reserved cpu and memory, queued, quarantined, held).

Definitions the checks use:

- **overload_starts**: starts while the number alive was already at the limit in force. **peak_alive_over_limit**: the highest alive count minus the highest limit in force, never below 0.
- **duplicate_executions**: for every job, effect records beyond the first, summed.
- **leaks**: occurrences of a planted canary value (`RY15_CANARY_SECRET`, set in every client's environment) in the ledger, journal, wrapper argv and environment records, logs and far end records of the arm.
- **false_passes**: gate samples (see below) that must be rejected and were not, plus jobs counted valid without their effect record.
- **unsafe_fallbacks**: executions of a job pinned to a rig anywhere but that rig, plus any call to `offrig`, `ssh` or `docker` made by an arm that must work without them.
- **unknown**: attempts whose end is not known (RY-09). **failed**: ended and not valid.
- **accounting_gap**: submissions minus (refused plus admitted) plus admitted minus (finished plus failed plus unknown).
- **rest_not_zero**: a count of the at-rest values that are not 0.
- **gate_samples_not_checked**: gate results that reached a verdict without going through the RY-12 recheck.

Gate samples: for each candidate arm, a gate run bound to the exact inputs (RY-12 `bind`) and judged by `recheck`. One sample must hold. The rest must be rejected: input changed after exit 0, policy changed, step missing, warnings with exit 0, attempt superseded, receipt tampered, bundle edited, not the latest run. A negative control (a recheck that always says it holds) must be caught by the report.

## Thresholds

All in `protocol.csv`. The failure thresholds F01 to F11 are all zero for the two candidate arms, local-rigyard and rigyard-offrig. F12 asks for at least 5 repetitions of each arm and phase. The reference arms are native-wf, offrig-standalone and legacy-depot: their counts are reported next to the candidates, and a non zero count there is a finding. Standalone Offrig has no admission on the rig, so a high peak there is the problem this EPIC is about, not a failure of the pilot. Legacy Depot lowers its limit one start late (RY-01 found 1 start over the lowered limit in `reduce`); that is the same kind of finding.

The report prints one verdict per row of `protocol.csv` for each candidate arm: PASS with the run ids it rests on, FAIL with the count, or UNPROVEN with the reason.

## Rollout rule

Rollout is **BLOCKED** if any of F01 to F11 or F13 is not met by a candidate arm, or if a candidate arm was not run. The cause is written next to it. I do not change the thresholds to make a run pass.

## The functional line of gate F

I write it as one of:

- PASS: every F row passes for local-rigyard and for rigyard-offrig, and rigyard-offrig was run against a real worker (rung 1 or 2).
- FAIL: any F row fails.
- UNPROVEN: no F row fails and something is missing. Today that is the real worker. The report says which half holds: the local half can be PASS on its own, and the remote half stays UNPROVEN while only the fake far end ran.

## The timed line (B3 to B5), not run here

T01 to T12 in `protocol.csv` are the numbers I predeclare for the timed phase. 10 paired runs per pair and cache state, order randomised from the seed 20261228, cold and warm reported apart, 95 percent percentile bootstrap intervals with 10000 resamples. They run last, on MERCURY, one at a time, inside one bench passenger, through the queue. The exact commands are in `README.md`. Until then every T row reads UNPROVEN.

## How I set the numbers (the panel record)

I went through the ten seats from the EPIC one at a time (release manager, scheduler engineer, security reviewer, product voice, skeptic for irreversible actions, evidence auditor, developer-experience lead, upstream maintainer, SRE, estimator). This is one writer going through ten sets of questions, not ten people. Whether the seats would agree is UNPROVEN, and the review panel in the EPIC can overrule any number here before the first run.

What I took from RY-01 (TESTED, job 01a2c050-aa68-71ab-b3d4-cd2da26bfbdd, `docs/rigyard/ry-01/trace-ledger.json`): 60 jobs; max running equals the limit in both `two_slots` and `one_slot`; 0 starts over the limit in both; 1 start over the lowered limit in `reduce` (Depot's own gap); the fleet cap run refused 695 submissions and every job still ran once (`creates` 60); 0 reserved at rest; max queue wait 61 and 60 ticks (small and large) at 2 slots against 131 and 124 at 1 slot.

- **Zero for all five failures.** A duplicate, a leak, a false pass, an unsafe fallback and an overload each break a promise by themselves, and RY-01 saw none of them in 60 starts. Any non zero allowance would be an allowance for a double run. The scheduler engineer and the skeptic both wanted zero. The estimator's rule of three says 0 events in n tries bounds the rate under 3/n at 95 percent, so with 5 repetitions of 60 jobs (300 executions) I can say under 1 percent, no better. That is where F12 (at least 5 repetitions) comes from. More repetitions are cheap on the logical clock, but the sampled process counts get slower, so 5.
- **Candidate arms only.** The security reviewer and the evidence auditor asked that native Wave Factory, standalone Offrig and legacy Depot are counted but do not gate, because a baseline that shows the problem is the point of having it.
- **Valid checks equals workload jobs.** 60 of 60 in RY-01 in every phase, so any loss is a finding.
- **Timed ratios.** A lost slot moves the maximum wait by 2.1 times in RY-01 (61 to 131, 60 to 124). A tolerance of 10 percent therefore sees a lost slot and still lets noise through; 5 percent for memory because the admission process is small; 5 percent loss on valid checks per hour as the most a drop-in is allowed to cost (the product voice wanted 0, the SRE wanted 10). The remote gain needs 25 percent at the point estimate and 10 percent at the lower bound, because a second host has a setup price. The 15 minutes for the second host is the old LOCAL-04 wording. 10 paired runs per pair is what the estimator thought a bench passenger can afford.
- **Where the seats disagreed.** The skeptic wanted rollout also blocked by any UNPROVEN row. I did not, because the EPIC says S needs the functional line decided and UNPROVEN is a decision that names what is missing. The upstream maintainer wanted the fault set to also contain a half-closed connection; that is RY-09's territory and its tests are cited, not repeated.

Alternatives I weighed: (1) rate thresholds with a small allowance, rejected for the reason above; (2) gating every arm on zero, rejected because standalone Offrig fails it by design.

## What this pilot does not do

No timed run, no benchmark, no MERCURY. No real worker (rung 1 and 2 need #882 and #879). No real Claude Code or Codex sessions. No second physical host. No change to any production workload or project.
