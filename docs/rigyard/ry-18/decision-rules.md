# RY-18: decision rules, written before any data

PROPOSED until the review panel of #852 records its thresholds in the issue and a commit freezes this file (see "Locking the protocol" in [study-plan.md](study-plan.md)). UNPROVEN: no panel has done that. The study has not started and no number below comes from data.

Measures are defined in [measures.csv](measures.csv). "Team" means one of the five teams, and "onboarded" means a person who reached M01.

## Read in this order. The first rule that fires decides.

| Order | Rule | Fires when | Outcome |
|---|---|---|---|
| R0 | Enough data | fewer than 4 of 5 teams finished the 90 days, or fewer than 80 percent of the weekly sheets came back, or fewer than 60 percent of the surveys per person-week came back | **Stop for lack of evidence.** The record names which of the three failed and what would fix collection |
| R1 | Severe incident | any M07 incident (S1) is unresolved at day 90 | **Shift effort** to reliability. Nothing in R2 to R5 is read as expand while it stays open |
| R2 | Onboarding | M03 is under 80 percent, or the median of M01 is over 60 minutes, or the median of M02 is over 2 | **Fix onboarding**, if retention among people who did get in (M06 over them) is at least 70 percent. If it is not, read R4 |
| R3 | Expand | all of the following hold: M06 is at least 70 percent overall and at least 60 percent in at least 4 teams; M04 is at least 60 percent; M12 is at least 75 percent; M09 is at most 1 percent; M08 is at most 5 per 1000 jobs; the mean of M11 is at least 3.5 in at least 4 teams and the mean of M20 is at least 4 | **Expand**: more teams, and the candidates in [next-investments.md](next-investments.md) may be read |
| R4 | Shift effort | M03 is at least 80 percent and M06 is under 50 percent, or M04 fell by more than half between days 15 to 28 and days 77 to 90 | **Shift effort** to the workflow around the scheduler (what people do with a queued job), and read the Q3 reasons to say which |
| R5 | Anything else | none of the above | **Stop for lack of evidence**, naming the measures that sit between the bounds |

## Why these shapes

* Data comes first because a study that lost its data decides nothing, and I would rather say so than pick the closest outcome.
* A severe incident outranks a good adoption number: a scheduler people like and that sometimes runs a job twice is not one to expand.
* Fix onboarding is only chosen when the people who got in stay. If they do not stay, onboarding is not the problem.
* Expand needs every line, and the retention line is checked per team too, so one team's enthusiasm cannot carry four others.
* A mixed result is "no evidence", not a soft yes.

## What each outcome allows

| Outcome | Allowed next | Not allowed |
|---|---|---|
| Expand | A candidate in [next-investments.md](next-investments.md) is filed as work once its own record exists in `evidence/` and its row reads recorded | filing any candidate whose measure is below its threshold |
| Fix onboarding | Work on the onboarding script and first-run messages; a second, shorter study of onboarding alone | any candidate |
| Shift effort | Work on the named area (reliability, or workflow) | any candidate |
| Stop for lack of evidence | A better collection kit, then a new study if the panel wants one | any candidate |

## Amendments

None. A change after day 0 goes here with a date and a reason, and the result is shown next to the original rule.
