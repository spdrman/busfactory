# RY-04: import report of a fixture-built Depot journal

The journal is built by `crates/busfactory-depot/tests/rigyard_import_856.rs`: a coordinator on the fake backend with three buses, seven passengers submitted, two finished (exit 0 and exit 3), one cancelled while queued, one left queued. Two rows are then edited by the test itself (one trip to `outcome_unknown`, one to `cancel_requested`) because the fake backend does not reach those states. It is the store's own baseline 100 schema. No copy of the live fleet's journal was used (that stays a follow-up).

Counts in and out (golden: `crates/busfactory-depot/tests/golden/rigyard_import_856.json`):

| | In (Depot) | Out (Rigyard) |
|---|---|---|
| passengers, jobs | 7 | 7 |
| trips, attempts | 7 (queued 1, running 1, outcome_unknown 1, cancel_requested 1, cancelled 1, failed 1, succeeded 1) | 6 (the queued trip has no attempt) |
| receipts | | 6: succeeded 1, command_failed 1, cancelled 1, unknown 3 (running, outcome_unknown, cancel_requested) |
| refused, downgraded to unknown | | 0, 0 |
| a second import | | already imported 7, nothing new written |

Rows left behind, by table: audit 1, buses 3, events 23, cache_keys 0, cache_key_buses 0, cache_destroyed 0, cache_forgotten_buses 0, cooling 0, logs 0, luggage 0, roster 0.

A second test (`every_depot_state_has_a_defined_treatment`) inserts one passenger for each of the 15 `PassengerState` values straight into a Depot-schema journal and expects 15 jobs, 13 attempts (staging and queued have none), 7 unknown held receipts and one receipt each of succeeded, command_failed, cancelled, timed_out, infrastructure_failed and rejected.
