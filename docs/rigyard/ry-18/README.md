# RY-18: adoption and next-investments evaluation

Ref spdrman/busfactory#870, part of #852. Documents plus one small check script. The study itself is outside the EPIC and was not run, so nothing here says anything about how people will take to Rigyard.

Evidence kinds are kept apart: INSPECTED (read in source at a pinned commit), TESTED (run through the depot, job id given), PROPOSED, UNKNOWN. Pin: main `e52deb1e0456de38cd324c68a4cb2be01e01d111`.

## Files

| File | What it is |
|---|---|
| [study-plan.md](study-plan.md) | The 90-day, five-team plan: questions, team slots, calendar, roles, collection, limits, how the protocol gets locked |
| [measures.csv](measures.csv) | 20 measures (M01 to M20) with definition, unit, source, collector, cadence, audience |
| [decision-rules.md](decision-rules.md) | Predeclared rules R0 to R5 for expand, fix onboarding, shift effort, stop for lack of evidence |
| [privacy.md](privacy.md) | What may be collected and where it may go |
| [onboarding-script.md](onboarding-script.md), [survey.md](survey.md), [measurement-sheet.csv](measurement-sheet.csv) | The test fixtures named in the issue |
| [next-investments.md](next-investments.md), [candidates.csv](candidates.csv) | Five candidates, the evidence each needs, the filing rule. All five read not recorded and not scheduled |
| [gaps.md](gaps.md) | Two gaps I found while reading, with the four headings |
| [check.sh](check.sh), [fixtures/](fixtures/) | The check that keeps the list honest, and the eleven fixtures it is tried against |

## Acceptance

| Line | Verdict | Evidence |
|---|---|---|
| A written 90-day, five-team study plan with measures for onboarding, retention and reliability and the predeclared decision rules | PASS for the written plan | [study-plan.md](study-plan.md), [measures.csv](measures.csv) (onboarding M01 to M03, retention M04 to M06, reliability M07 to M09), [decision-rules.md](decision-rules.md). PASS means the document says what the line asks for. The thresholds are PROPOSED: UNPROVEN that the review panel has set them, and the plan says a study may not start until it has. Cross-references between the documents and the measure table are checked by `check.sh`, job 01a2c358-4551-74ae-ad59-c87eb0dbf02f |
| A list of the next-investment candidates, each with the evidence that would justify it | PASS | [candidates.csv](candidates.csv) and [next-investments.md](next-investments.md): C1 to C5, each with named measures and a threshold, and each with what I could not tell from reading. The migration table's FLEET-07, FLEET-08, FLEET-09 (superseded part), FLEET-05 and EXPAND-01 are all accounted for |
| No candidate is scheduled before its evidence is recorded | PASS | State: 0 of 5 rows scheduled, 5 of 5 not recorded. Mechanism TESTED: `check.sh` refuses a scheduled row without recorded evidence, a recorded row with no reference or no file, a measure nobody defined (in the csv or in any document) and an empty list. Red first: with no list the check failed (passenger 01a2c352-5150-7416-9b77-5368161c9129 ended failed), then the two newest rules were red alone (01a2c355-b140-75d0-8f1b-18c48aff5ea6, 2 FAIL lines), then green (01a2c358-4551-74ae-ad59-c87eb0dbf02f, exit 0: the real list, 2 fixtures that must pass, 9 that must be refused). The check cannot stop a person from filing an issue by hand. It stops the list from saying so |

## Not proven

* UNPROVEN: that the thresholds are the right ones. They are a proposal, with no data behind them.
* UNPROVEN: that the onboarding script works. It was not run and not timed. The command names come from the RY-13 map.
* UNPROVEN: that the collection kit exists. The export script and the sampler are specified in [privacy.md](privacy.md) and [measures.csv](measures.csv), and not written.
* UNKNOWN: whether wait reasons are kept with wall-clock minutes, and whether a peak memory per attempt reaches the receipt ([gaps.md](gaps.md)).
* UNKNOWN: whether participants' employers allow usage counts to be collected at all.
* Blocked by RY-15 (#867), which is open. I did not need its numbers: the plan is written to read them later, and the functional pilot's thresholds can only tighten the bounds in decision-rules.md R3.

## Contrast

No screen, colour or theme is touched, so there are no text and background pairs to measure.

## WRAPPER-CHECK

No Rust. `check.sh` has one function, `check`, with two callers in the file (the real list and every fixture, twelve calls). No new struct, const or newtype.
