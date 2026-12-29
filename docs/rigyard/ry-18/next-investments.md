# RY-18: next-investment candidates and the evidence each would need

Five candidates. None is built here and none is scheduled: every row of [candidates.csv](candidates.csv) reads `scheduled = no` and `status = not_recorded`. [check.sh](check.sh) fails on a row that is scheduled while its evidence is not recorded, on a recorded row with no evidence file, and on a measure nobody defined.

## The filing rule

An issue for a candidate is opened only when all of these hold:

1. The study ended with outcome **Expand** (decision-rules.md R3).
2. A file `docs/rigyard/ry-18/evidence/<id>.md` exists with the measure values per team, the window, the number of people behind each and the keeper's name for the role. [check.sh](check.sh) looks for it.
3. The row in [candidates.csv](candidates.csv) is changed to `recorded` with that file as the reference, in the same change that adds the file.
4. Only then `scheduled` may become `yes`.

The candidate's own threshold has to clear. A request in the survey alone justifies nothing (C3 shows how a request is counted next to a measure, never instead of one).

| Id | Candidate | Where it came from | Evidence that would justify it | What I could not tell from reading |
|---|---|---|---|---|
| C1 | Predictive scheduling | EPIC | At least 50 percent of attempts at or under 60 percent of the memory requested, in 3 or more teams (M15); run time ratio 90th to 50th percentile of 2 or less for at least half of repeated check identities (M15); memory or CPU limits behind at least 25 percent of queue minutes (M16) | Whether over-asking is common. The receipt carries no peak, and the reason is not stored with wall-clock minutes, so a sampler would be needed ([gaps.md](gaps.md)) |
| C2 | One execution shared by identical safe checks | FLEET-07 and FLEET-08 (deferred here) | At least 15 percent identical checks in 3 or more teams, at least 30 percent of them overlapping in time, and no side effect a second caller would miss (M14) | How often identical checks overlap. RY-04 receipts record the input digest, so counting is possible without new capture (the migration table says so), but I did not count anything |
| C3 | Team features | EXPAND-01 (deferred here) | At least 20 percent of queue minutes spent behind another person's work in 3 or more teams (M16), and at least 5 distinct requests naming the same feature from 3 or more teams (M19), and outcome Expand | Whether people contend with each other or only with their own agents. Needs the M16 sampler |
| C4 | Cancel superseded jobs by policy | FLEET-09 (the superseded half, deferred here) | At least 10 percent of jobs superseded in 3 or more teams (M17), and people not already cancelling by hand more than 15 percent (M13) | Whether people already do it. Duplicate starts are already rejected by RY-09 |
| C5 | Send only changed blobs | FLEET-05 (dropped, reopened only if the pilot says so) | Transfer above half of remote attempt time on the highest RY-03 rung that ran (M18, from B5) | Everything: the number comes from the timed phase and is UNPROVEN until it runs |

## Not candidates

Real-session proof for Claude Code and Codex, timings across two physical machines, and everything the EPIC lists as out of scope are follow-ups, not investments evaluated here.
