# RY-18: the 90-day, five-team adoption study (a plan, not a run)

This is the plan for a study that runs outside the EPIC. I wrote it so the study can start the day the pilot (RY-15, #867) says the scheduler is safe to hand to other people, and so that nobody has to invent the rules after seeing numbers. Nothing in it was run. Every threshold is PROPOSED until the review panel of #852 records it (see "Locking the protocol").

Evidence kinds are kept apart: INSPECTED (read in source at a pinned commit), TESTED (run through the depot, job id given), PROPOSED, UNKNOWN. Pin for everything I read: main `e52deb1e0456de38cd324c68a4cb2be01e01d111`.

## What the study has to answer

A scheduler that people stop using has failed, whatever its benchmarks say. So the study asks four things, in this order:

1. Do people get started without me in the room? (onboarding: M01, M02, M03)
2. Do they keep using it when nobody tells them to? (M04, M05, M06, M12, M13)
3. Does it stay out of the way and stay correct? (M07, M08, M09, M10, M11, M20)
4. If they use it, what do they run into that one of the next investments would fix? (M14 to M19, only read after 1 to 3 are decided)

The measures are defined once in [measures.csv](measures.csv): name, definition, unit, source, who collects, cadence, who sees it.

## Five teams

A team is people who share a set of repositories and a set of hosts. I do not name teams here, and no client data goes in any record.

| Slot | What the team looks like | Why |
|---|---|---|
| 1 and 2 | One Linux machine each, local mode only, no Offrig | local mode is the first promise of the architecture contract |
| 3 and 4 | A second Linux host reachable over SSH or Tailscale, Offrig on | the remote path is the second promise |
| 5 | Heavy Wave Factory use with agent sessions in parallel | this is the workload the EPIC began with |

Across the five: at least two programming languages, at least one team that has never used the Depot, at least one that has. Nobody is picked for being keen. If a team drops out in the first 14 days, a replacement with the same slot starts then and its day 0 is its own. Teams are compared by counts, never ranked by people.

## Calendar

| Day | What happens |
|---|---|
| -14 to -1 | The panel records the thresholds (decision-rules.md is frozen by a commit). The keeper sets up the collection kit on each team's machines and rehearses [onboarding-script.md](onboarding-script.md) once on a fixture repository. |
| 0 to 7 | Onboarding. Each person runs the script and fills the onboarding rows of the sheet. After day 7 nobody is told to use it. |
| 14 | Checkpoint 1. If M03 is under 60 percent the study pauses, onboarding is fixed, and the 90 days restart once for every team. This can happen once. |
| 15 to 90 | Measurement window for M04, M05, M06 and everything that is a rate. Days 0 to 14 are collected and reported apart, because the first weeks measure novelty. |
| 45 | Checkpoint 2. Data sufficiency (decision-rules.md R0) and open S1 incidents are read. Nothing is decided. |
| 90 | The keeper fills the decision record. The review panel reads it and records the outcome. |

Weekly: the survey (Monday) and the sheet (Friday), about three minutes per person. The export script runs on its own every night on each host and writes one line per person-week.

## Roles

* **Keeper**: runs the kit, holds the key file, fills the sheet, writes the decision record. A role, not a named person: no person is assigned yet.
* **Participants**: use it or do not, fill the weekly survey, tell the keeper about incidents.
* **Review panel**: the ten seats of #852. Sets and records the thresholds before day -14, reads the day 90 record, decides.

## How each measure is collected

Journal measures come from the Rigyard journal on the machine itself. The fields I rely on all exist in the RY-04 schema ([schema.md](../ry-04/schema.md)): `principal`, `input.digest`, `command.argv`, `toolchain`, `env[].name`, `timings.submitted_ms` and `timings.started_ms`, `outcome.class`, the cancels table, `wave` and `lane`. Survey measures come from [survey.md](survey.md). Incidents and bypass counts go in [measurement-sheet.csv](measurement-sheet.csv). The rules for what may be collected and where it may go are in [privacy.md](privacy.md).

Two things I looked for and did not find. They are written up with the four headings in [gaps.md](gaps.md):

* A bypass leaves no record (INSPECTED, [route.rs L421-L427](https://github.com/spdrman/busfactory/blob/e52deb1e0456de38cd324c68a4cb2be01e01d111/crates/busfactory-rigyard-cli/src/route.rs#L421-L427)), so M12 is self-reported.
* Peak memory per attempt and wait minutes by reason are not receipt fields, so M15 and M16 need a small sampler. The sampler is PROPOSED, not written.

## What the study cannot tell me

* Five teams is a small sample. I report counts and ranges per team, no p-values.
* Volunteers are keener than the average team. The "no instruction after day 7" rule limits that, it does not remove it.
* There is no control group that never saw it. Retention is read against the survey item "I would miss it", not against a counterfactual.
* The field timings (M10) are daily-use numbers, not benchmarks. They never settle a timed gate (B2 to B5 do that) and never get compared across setups.
* Holidays and release crunches move use. The calendar is read against the teams' own dates and the keeper notes them in the sheet.

## Locking the protocol

The thresholds in [decision-rules.md](decision-rules.md) and [candidates.csv](candidates.csv) are my proposal. UNPROVEN: no panel has set them. A study may not start until the panel has recorded its thresholds, and how it chose them, in this issue and a commit has frozen the files. A change after day 0 is a dated amendment that says why and is shown next to the result. A threshold moved after looking at data does not count for the decision.

## What stays out of the plan

No predictive scheduling, sharing of identical checks, team features, superseded-job cancellation or changed-blob transfer is built here, and none is scheduled: [next-investments.md](next-investments.md) says what evidence each would need, and [check.sh](check.sh) refuses a list that schedules one without it.
