# RY-18: what the study may collect and where it may go

PROPOSED, to be frozen with the rest of the protocol. The rules come from the architecture contract of #852: no new model accounts, no hosted scheduler, nothing leaves the operator's machines.

## Rules

1. **No outside service.** No hosted survey, no analytics, no error reporting, no telemetry. The survey is a plain text form each person fills on their own machine. Offrig's release binaries send telemetry by default, so a team on the remote path runs the build with it turned off, and RY-03 is where that gets verified. Until it is verified for the build in use, a team does not take the remote path in the study.
2. **No new accounts.** Nobody opens an account anywhere to take part. Model authentication stays where it is today.
3. **Files move only between machines the keeper and the teams already operate.** The nightly export and the weekly sheet are copied to the keeper over the channel the team already uses for its own files. The keeper keeps them on one machine.
4. **Pseudonyms.** Each person is p01, p02 and so on. The table that links a pseudonym to a person is one file, kept by the keeper, never stored next to the data.
5. **Counts, not content.** The export script reads the journal read-only and writes only: pseudonym, week, counts per outcome class, queue wait percentiles, and for M14 and M17 a salted hash of the check identity. It never writes a command line, a path, an environment value, a log, a branch name or a repository name. The salt is per team, kept on the team's machine, and it means a hash from one team means nothing to another.
6. **The sampler** (M15, M16) writes reason codes, a pseudonym, and a memory figure. Nothing else.
7. **Free text** (survey Q4) must not name a client, a customer, a person outside the study or a secret. The keeper reads it, strips anything that does, and codes it for M19.
8. **Reporting.** Results are per team and for all five together. A table cell that covers fewer than three people is merged into the team total. Nothing is reported per person, and nothing goes to a manager per person.
9. **Leaving.** Anybody can leave at any time. Leaving is recorded as an exit with the reason they choose and counts against the scheduler, not against them.
10. **Retention of the data.** Per-person rows are kept until 30 days after the decision record and then removed by the keeper. The aggregates and the decision record stay in the repository.
11. **Incidents of kind leakage** (M07) stop the study for that team the same day and are written up before it resumes.

## What this plan does not cover

UNKNOWN: whether any participant's employer has rules about local usage data that these rules do not satisfy. The keeper asks before day -14. I did not check, and I did not send anything about anyone to anywhere.
