# RY-04: the outcome taxonomy and the exit code mapping

Seven classes: `succeeded`, `command_failed`, `cancelled`, `timed_out`, `rejected` (never launched), `infrastructure_failed`, `unknown`. Unknown is a class of its own with a reason (crash_recovery, ambiguous_reserved_code, bare_code_without_proof, dispatch_ambiguous, client_lost, report_missing, imported_unknown). Nothing converts it to success or failure. An unknown attempt holds its job until a resolution with evidence appends a later receipt revision.

The full machine-checked table is [outcome-map.csv](outcome-map.csv), a copy of `crates/busfactory-rigyard-journal/tests/golden/outcome-map.csv`; a test compares the golden with what `classify_depot_code` and `classify_offrig` return. Two more tests run every code 0 to 255 against every evidence kind and context (more than 100000 combinations) and fail on any success from weak evidence, any success from a reserved code and any class without its reason.

## Depot (INSPECTED at `a773aaf`: [outcome.rs L10-L26](https://github.com/spdrman/busfactory/blob/a773aaf17ece85e9f49323e526e1b73f50576d1f/crates/busfactory-depot-core/src/outcome.rs#L10-L26), [register.rs L23-L34](https://github.com/spdrman/busfactory/blob/a773aaf17ece85e9f49323e526e1b73f50576d1f/crates/busfactory-depot/src/register.rs#L23-L34))

Depot says itself that the wrapper codes can collide with a command's own exit code, so the structured outcome wins. `classify_depot_outcome` maps the structured kind one to one (unschedulable becomes rejected). For a bare code:

| Code | Name | Never launched | After a confirmed launch |
|---|---|---|---|
| 201 | validation | rejected | unknown (bare_code_without_proof) |
| 202 | transport | unknown (dispatch_ambiguous), the submission may have landed | same |
| 203, 204, 205 | cancelled, timed out, infrastructure | unknown (bare_code_without_proof), they become the named class only with structured evidence | same |
| 206 | unschedulable | rejected | unknown |
| 207 | unknown | unknown | unknown |
| 208 | not built | rejected | unknown |
| 209 | wait expired | not an outcome, the passenger goes on | not an outcome |
| 210, 211, 212 | session registration refused, before submission | rejected | unknown |

A rejected result from a bare code is a client-side refusal: when no job row exists nothing is recorded.

## Offrig (INSPECTED at `37fc3e4`: [error.rs L61-L75](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/error.rs#L61-L75), [lib.rs L81-L87](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/lib.rs#L81-L87), [loopback.rs L30-L43](https://github.com/spiritledsoftware/offrig/blob/37fc3e412b4085fe1c1d673aaec9d5f329b06637/crates/offrig/src/loopback.rs#L30-L43))

Offrig passes the remote command's exit code through (`from_remote_code`) and uses 124 for a write-back conflict, 125 for any Offrig error, 126 and 127 for a command it could not execute or find, and 130 or 143 when interrupted. 137 is the SIGKILL convention. The same number can therefore be the command's own exit or Offrig's. Without a run report:

* 124, 125, 126, 127, 130, 137, 143 map to unknown (ambiguous_reserved_code).
* 0 is succeeded and any other code is command_failed, but only with proof that the process ended (a runtime report or a remote acknowledgement). With a weaker or no evidence the result is unknown (bare_code_without_proof).

With a run report (`error_code`, command exit code, signal), as the panel decided, plus one refinement of mine, marked R below:

| Code | Result |
|---|---|
| 124 with error `writeback_conflict` | the class follows the reported command exit, and `artifacts.write_back` is `conflict`, so the artifact set is never clean |
| 125 | rejected before launch, infrastructure_failed after launch, unknown when there is no error code |
| 126, 127 | rejected when Offrig says command_not_executable or command_not_found |
| 130, 143 | cancelled when a cancel request is on record and a signal is reported, else infrastructure_failed |
| 137 | timed_out when a deadline kill is recorded, else infrastructure_failed |
| any reserved code (R) | command_failed when the report shows no Offrig error, no signal and the same exit code, since then it was the command's own exit |

PROPOSED, to revisit: 124 as a success class with a conflict flag (the panel's skeptic wanted infrastructure_failed; Wave Factory decides what an unclean artifact set means), and the 126/127 split once Offrig reports say who produced the code. No Offrig binary was run for any of this: telemetry is on by default in release binaries and nothing here needed one, so every Offrig line is INSPECTED, not TESTED.
