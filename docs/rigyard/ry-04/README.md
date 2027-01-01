# RY-04: durable job, attempt and receipt schema

Pin: Depot main `a773aaf17ece85e9f49323e526e1b73f50576d1f`. Evidence kinds are kept apart: INSPECTED (read in source at a pinned commit), TESTED (run through the depot, job id given), PROPOSED, UNKNOWN. Nothing here is PASS without a job id. Nothing was timed and nothing ran on MERCURY.

## Files

| What | Where |
|---|---|
| Crate (types, canonical JSON, outcome mapping, journal, Depot import) | `crates/busfactory-rigyard-journal/` |
| Schema, golden records, outcome table, kill-point list | `crates/busfactory-rigyard-journal/tests/golden/` |
| Import test and its golden report | `crates/busfactory-depot/tests/rigyard_import_856.rs`, `crates/busfactory-depot/tests/golden/rigyard_import_856.json` |
| Field map and compatibility rule | [schema.md](schema.md) |
| Outcome taxonomy and the exit code table | [outcomes.md](outcomes.md), [outcome-map.csv](outcome-map.csv) |
| Storage choice, migrations, import | [storage.md](storage.md), [import-report.md](import-report.md) |
| Panel decisions | [decisions.md](decisions.md) |

## Acceptance

| # | Line | Result | Evidence |
|---|---|---|---|
| 1 | The schema carries every field of the delivery list and is versioned with a documented compatibility rule | PASS | `the_delivery_list_is_carried` checks a JSON pointer for 19 fields plus bus arch, signature envelope and digest in the golden records; `versions_are_read_by_the_compatibility_rule` and `an_unknown_reason_or_evidence_kind_reads_as_unrecognized_never_as_success` exercise the rule. Job 01a2c090-56ad-767b-9452-b492b5d35a93. Rule in [schema.md](schema.md) |
| 2 | After a kill at every injected point, reload is consistent: no attempt without its dispatch intent, no receipt without an attempt, no lost job | PASS for a process kill | `reload_is_consistent_after_a_kill_at_every_point`: the writer is a child process that calls `abort()` at kill point k, for each of the 94 points of a four job life (submit, intent, launch, cancel, close, recover, resolve, new attempt). 45 of the 94 kills left an attempt open. After each: `check()` is empty, every acknowledged write is present and in the same or a later phase, `recover` turns each open attempt into unknown (crash_recovery, no exit code), a second `recover` changes nothing, and held jobs can be resolved and given a new attempt. The list of points is checked in (`kill-points.txt`) and a test fails if a write step is added or renamed. Job 01a2c090-56ad-767b-9452-b492b5d35a93. Red first: jobs 01a2c06e-cedd-73c0-8a13-48c96c8b605b (31 failed, the only pass is the helper test that does nothing without its environment variable) and 01a2c06f-7200-7282-b478-360cad52dcb3 |
| 3 | Unknown outcomes are representable and never collapse into success or failure | PASS | `unknown` is a class with a reason; `an_unknown_outcome_is_kept_apart_and_holds_the_job`, `recovery_turns_every_open_attempt_into_unknown_exactly_once`, `resolving_appends_a_revision...`, `offrig_codes_never_turn_ambiguity_into_success_or_failure` (more than 100000 code, evidence, report and context combinations) and `every_depot_code_has_one_answer_and_none_of_them_is_a_verdict`. Job 01a2c090-56ad-767b-9452-b492b5d35a93 |
| 4 | Golden files are checked in and a test fails on any silent field change | PASS | 14 golden records, 3 JSON Schema files, the outcome table, the kill-point list and the import report, each compared byte for byte. Negative control: with the serialized name of `Job.lane` changed to `lane_name` and nothing else, 4 of the 9 golden tests fail (job 01a2c089-fb21-75bf-8cf9-8a7fd2c3bdfa). Without goldens the tests were red (01a2c06e-cedd-73c0-8a13-48c96c8b605b) |

Test counts on the final tree, job 01a2c090-56ad-767b-9452-b492b5d35a93: crate tests 32 passed (golden 9, journal 15, outcome 5, crash 3), plus 4 passed in the Depot import test, 0 failed. The workspace guard `every_crate_forbids_unsafe_code` passes with the new crate (job 01a2c082-fba4-7213-afd5-1b44c3d633b7). Command: `cargo test --locked -p busfactory-rigyard-journal --all-features` and `cargo test --locked -p busfactory-depot --test rigyard_import_856`.

Re-run on the merged tree (main at `e52deb1e`), job 01a2c368-cf90-701e-a219-d5b970f7ce23, each cargo run on its own so no exit code is lost: the journal crate 34 passed, 0 failed (golden 9, journal 15, outcome 5, crash 3, plus 1 each in `jobs_865` and `open_race_865` that came with RY-13; 3 helper tests that print the goldens are ignored by design), the Depot import test 4 passed, and `every_crate_forbids_unsafe_code` 1 passed. This closes the point that job 01a2c090 joined two cargo runs with `;`. Log: [evidence/depot-main-recheck-01a2c368-cf90-701e-a219-d5b970f7ce23.log](evidence/depot-main-recheck-01a2c368-cf90-701e-a219-d5b970f7ce23.log).

Import of the fixture-built Depot journal: 7 passengers and 7 trips in, 7 jobs, 6 attempts and 6 receipts out (succeeded 1, command_failed 1, cancelled 1, unknown 3), 0 refused. See [import-report.md](import-report.md).

## Not proven

* UNPROVEN: a verifier with a coordinator public key. The receipt carries the digest and a signature envelope and a test shows one changed field changes the digest, but nothing here creates or checks a signature.
* UNPROVEN: the receipt asked for in the attestation comment on #856 (`busfactory depot receipt <id> --json` with the image digest started, the bus by name and arch, the limits as applied, the paths left out of the luggage, a log hash and a coordinator signature that a verifier accepts and refuses after one changed field). The journal carries those fields as nullable (schema.md), but the command does not exist, Depot does not record most of them (#874 for the digest, #876 for the left out paths), and no signing key or crypto crate is in the workspace. What would prove it: the command, byte identical output for one passenger twice, a verifier test with a changed field. It is a Depot change, not part of the four acceptance lines of #856.
* UNKNOWN: durability across an OS crash or power loss. The kill is a process abort, and `synchronous=FULL` is SQLite's promise, not something I tested.
* UNKNOWN: how Offrig behaves with a real run report. Every Offrig line is INSPECTED at `37fc3e4`, nothing ran, and no Offrig binary was started.
* UNKNOWN: oddities of the live fleet's journal. The import is tested against a fixture-built journal only.
* The journal assumes one writer process. Fencing of a second owner is RY-08.

## What this unblocks

RY-05 (#857), RY-09 (#861), RY-10 (#862), RY-12 (#864), RY-13 (#865) can read the types. The host-wide limit counter that RY-01 found missing is a nullable field on the attempt intent (`intent.host_limit`); filling and checking it belongs to RY-05 and RY-08.

## WRAPPER-CHECK

Every new struct, fn and const names its test. Reuse: `ms`, `unms`, `bad`, `canonical_json`, `body_digest` (seal and verify), `Classification::of` and `::unknown`, `Outcome::unknown` (recover, classify, import), `Journal::insert_job`, `insert_attempt` and `insert_receipt` (a native write and the import), `build_receipt` (close, recover, resolve, import), `attempts_where`, `text`, `number`, `arch`, `sha256` and `read_json` in the import. Invariant: `Journal::atomically` (rollback and commit points for 9 writes), `read_record` (refuses a higher major before parsing), `verify_receipt`, `Digest` (validates sha256 and 64 hex), all `validate` fns. Conversion: `job_from_request`, `depot_trips`, `attempt_from_trip`, `classify_*`. Contract: the record types (the schema needs named types), `with_kill_hook` (the seam the crash harness uses, the only caller outside tests is none). Grouping: `Submitted`, `Evidence`, `Tally`, `JobStatus`, `RunReport`, `AttemptContext`, `ImportReport`, `TripRow`, and the schema sub-records (each has two or more fields that vary together). No single-field newtype other than `Digest`. One-caller consts live inside their function.
