# RY-04: the job, attempt and receipt schema (version 1.0)

Types and JSON Schema live in `crates/busfactory-rigyard-journal`. The schema files are `crates/busfactory-rigyard-journal/tests/golden/schema/{job,attempt,receipt}.schema.json`, one golden record per case is under `tests/golden/records/`, and a test compares both byte for byte with what the Rust types produce. Evidence kinds follow the EPIC: INSPECTED (source at a pinned commit), TESTED (depot job id in README.md), PROPOSED, UNKNOWN.

## Records

| Record | What it is | Written |
|---|---|---|
| `job` | what was asked, by whom, with which inputs. Immutable | once, by `submit` |
| `attempt` | one try of a job on one target. Its dispatch intent is part of the row, so an attempt cannot exist without it | `record_intent` (phase `intent_written`), then `confirm_launch` (`launch_confirmed`), then closed by a receipt |
| `receipt` | what is known about how an attempt ended. Append-only revisions, each sealed with a digest | `close` (revision 1), `resolve` (revision 2 and up) |

A job with no attempt is queued. Queue order and fairness are not part of this schema (RY-05).

## Where each field of the delivery list lives

| Delivery list | JSON path | Record |
|---|---|---|
| job | `job_id`, `idempotency_key`, `submitted_ms` | job |
| attempt | `attempt_id`, `job_id`, `number`, `phase` | attempt |
| principal | `principal.{name,kind,client}` | job |
| project and rig trust reference | `trust.{project,project_trust_digest,rig.{name,trust_digest}}` | job |
| wave, lane | `wave`, `lane` (a lane needs a wave) | job |
| command | `command.{argv,cwd}` | job |
| input digest | `input.{kind,digest,base_commit}` | job |
| environment | `env[].{name,value,redacted}`: sorted by name, a value is present exactly when not redacted | job |
| toolchain | `toolchain.{name,channel,image_alias}` | job |
| resource request, placement | `resources`, `placement.{platform,requires,pinned_target,allow_fallback}`, `limits` | job |
| target | `intent.target.{kind,name,arch,id}` (kinds: local, offrig, depot_bus, unplaced) | attempt, copied into the receipt |
| reservation id, dispatch intent | `intent.{recorded_ms,reservation_id}` | attempt |
| host-wide limit counter | `intent.host_limit.{scope,generation,limit_in_force,running_before}` (nullable, filled by RY-05 and RY-08) | attempt |
| start, end, signal | `launch.launched_ms`, `timings.{started_ms,ended_ms}`, `outcome.signal` | attempt, receipt |
| timings | `timings.{submitted_ms,intent_ms,launched_ms,started_ms,ended_ms,cancel_requested_ms}` | receipt |
| artifacts | `artifacts.{files[],missing[],left_out[],write_back}` | receipt |
| log digests | `logs[].{stream,bytes,digest,truncated}` | receipt |
| outcome | `outcome.{class,unknown_reason,end_evidence,command_exit_code,signal,raw_exit,oom,error_code,message}` | receipt |
| image digest started, limits as applied | `launch.{image_digest,applied_limits.{memory_max_bytes,memory_swap_max_bytes,cpu_quota_us,cpu_period_us,pids_max}}` | attempt, copied into the receipt |
| identity of the receipt | `revision`, `previous_digest`, `digest`, optional `signature.{alg,key_id,value}` | receipt |

The test `the_delivery_list_is_carried` checks a JSON pointer for each of these in the golden records. The extra fields in the last block come from the comment on #856 about the release attestation: image digest, bus name and arch, limits as applied, paths left out of the luggage, a log digest and a signature envelope.

## Compatibility rule (panel decision D3)

* Every record carries `schema_version` written `major.minor`. This build writes 1.0.
* A reader refuses a record whose major differs from its own with `UnsupportedSchema`, before it looks at any other field.
* Inside one major a reader accepts any minor, ignores fields it does not know and never rewrites a stored record. Receipts are append-only, and their digest is checked over the stored bytes, so an unknown field stays covered.
* A minor bump may add optional fields, new `unknown_reason` values and new `end_evidence` values. A reader maps a value it does not know to `unrecognized`, which is never accepted when writing and never counts as proof. A minor bump may not remove, rename or retype a field, change what it means, change the canonical form, or add an outcome class (an unknown class fails to read).
* A major bump needs a migration function, a golden before and after pair, and readers that refuse the higher major.
* The golden tests are strict even though the reader is not: any added, removed, renamed or retyped field changes the JSON Schema or a golden record and fails a test.

## Canonical form and the receipt digest (D5)

Canonical JSON: keys sorted, no whitespace, UTF-8, integers only (a float is an error), absent values written as explicit `null`. The digest is sha256 over the receipt without `digest` and `signature`. Only stored values go in, no clock is read, so the same attempt gives the same bytes twice. `signature` is an envelope that this ticket carries and never creates or verifies. Public-key signing needs a crypto dependency the repository does not have, so a verifier with a coordinator key is UNPROVEN here.

## Validation rules that live in code

* A job needs a program, a principal, an idempotency key, a non-zero execution timeout, a digest for tree and luggage inputs, sorted unique env names, and no value on a redacted entry.
* An outcome class other than `rejected` and `unknown` needs end evidence that proves the process ended. `local_child_reaped` proves it on a local target only, never on an Offrig target, because a client crash kills the remote command and says nothing about it.
* `succeeded` means exit code 0, no signal and no missing required artifact. `command_failed` needs a non-zero exit code or a signal. `unknown` carries a reason and no evidence is needed.
* `rejected` on a launched attempt needs a runtime report or a remote acknowledgement that the command never started.
* An attempt that never confirmed a launch can only end as rejected, infrastructure_failed, cancelled or unknown.

## Lifecycle and the rule that stops a second dispatch

```
submit -> record_intent -> confirm_launch -> close(receipt rev 1)
                \                |
                 +--- restart ---+--> recover: receipt rev 1 = unknown (crash_recovery), attempt held
held -> resolve(evidence) -> receipt rev 2 (previous_digest = rev 1 digest), job free again
```

A job accepts a new attempt only when every earlier attempt is closed and not held. A partial unique index in SQLite enforces the same thing, so a second writer cannot open two. A cancel request is stored (`cancels`) and ends nothing: only a receipt with evidence closes an attempt. After a cancel request no new attempt starts.
