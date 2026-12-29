# RY-04: storage choice, migrations and the Depot import

## Choice (panel decision D1)

A new library crate, `busfactory-rigyard-journal`, with its own SQLite file: WAL, `synchronous=FULL`, `foreign_keys=ON`, tables `jobs`, `attempts`, `receipts`, `cancels`, `imports`, `schema_meta`, and `PRAGMA user_version` migrations (baseline 1, refuses a newer version). Nothing links the crate except a dev-dependency of `busfactory-depot` for the import test, so Depot keeps running on its own file untouched.

Why not adapt [store.rs](https://github.com/spdrman/busfactory/blob/a773aaf17ece85e9f49323e526e1b73f50576d1f/crates/busfactory-depot/src/store.rs#L13-L148): it lives in the crate that links Swarm and docker code (the RY-01 map marks that code for retirement), it models passengers and trips with 15 states, and changing it in place would put Depot's own journal at risk. Why not an append-only log: crash consistency would be hand-rolled, where SQLite gives atomic transactions that the kill-point test exercises.

What the database enforces on its own: foreign keys (no receipt without an attempt, no attempt without a job), `NOT NULL` and `CHECK` on the intent (an attempt row is born with its intent), phase and held consistency, and a partial unique index so a job has at most one attempt that is open or held. `Journal::check` re-verifies all of it plus every record's version and every receipt digest and revision chain; a test damages a copy five ways and expects each to be reported.

Rollback: remove the crate, its lock entry and the dev-dependency line. No other crate depends on it and no build flag was needed. Depot's journal is never written: the import opens it read-only.

## Migrations from Depot's journal (D6)

`Journal::import_depot` (cargo feature `depot-import`, raw SQL, never links the Depot crate) opens a Depot journal read-only and accepts user_version 100 only. Passengers become jobs, trips become attempts and the final outcome becomes receipt revision 1 with evidence `imported_record`, from the structured fields only. Each passenger is one transaction, and a second run finds the passenger in `imports` and does nothing. Imported jobs carry `imported_from` and are never dispatchable.

| Depot state | Result |
|---|---|
| staging, queued | job only, no attempt |
| submitted, pending_capacity, starting, running, collecting, outcome_unknown | attempt closed and held, outcome unknown (imported_unknown) |
| cancel_requested | the same, plus a stored cancel request |
| succeeded, failed, cancelled, timed_out, infrastructure_failed, unschedulable | the class of the structured outcome (failed is command_failed, unschedulable is rejected) |

A terminal record that does not satisfy the receipt rules (for example succeeded without exit code 0) is imported as unknown and counted in `downgraded_to_unknown`. A trip with no bus gets the target kind `unplaced`.

Not imported: log text, events, buses (only name and arch go on the attempt target), roster, cooling, cache tables, audit, luggage blobs, tokens, and every environment value (names are kept, all marked redacted). The report counts the rows it left behind per table.

Import report of the fixture-built journal: [import-report.md](import-report.md).
