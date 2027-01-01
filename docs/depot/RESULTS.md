# Logs, results, parcels and cleanup (#417)

## Turning runners on

Set `server.bus_url` to the `https://` address buses reach the coordinator at, and
`server.bus_ca` to the CA file when the certificate isn't from a public one. Every approved image
then has to carry `depot-runner` (see [RUNNER.md](RUNNER.md)). Without `bus_url` the passenger's argv is
the container's command, the engine's exit code is the result, and a passenger with a required parcel
can't succeed.

Each trip gets its own token, made from a key in `<state>/runner.key`. It opens that trip's
endpoints only, and stops working when the trip is over.

## Output

Chunks are numbered from 1 per trip. Read with `logs?cursor=N` and pass `next_cursor` back.
`eof` means the passenger is settled and you have everything there is. `truncated` means something is
missing: the passenger went over `limits.max_log_per_passenger`, the runner lost the coordinator, or the
cleanup purged it. In that last case `purged_by` names the setting that took it. Output is in the journal before the service is removed. When the runner never sent any, the
engine's own copy is kept instead.

## How a trip ends

| The coordinator has | State | Notes |
|---|---|---|
| report: exit 0, nothing missing | `succeeded` | not if the engine says the container failed |
| report: non-zero exit or a signal | `failed` | `command_exit_code` is the command's |
| report: exit 0, a required pattern matched nothing | `failed`, `parcel_missing` | |
| report: exit 0, a required file couldn't be sent | `infrastructure_failed`, `parcel_missing` | the message says why |
| report: timed out | `timed_out` | |
| report: cancelled, and nobody asked | `infrastructure_failed` | |
| no report, but a signed report line in the container's output | what that report says | the coordinator reads the last lines of the service's logs before it removes the service |
| no report and no line, container over | `outcome_unknown`, `runner_report_missing` | never a success, never `infrastructure_failed`; a report that still arrives within `limits.report_grace_seconds` settles it |
| report, then the bus or service is lost | what the report says | |
| no report, bus or service lost | `outcome_unknown` | |

`oom` is `proven` when the runner saw the kernel's kill count go up in its cgroup, and `suspected`
for exit 137 or SIGKILL without that.

The coordinator only stops a runner itself `limits.report_retry_seconds` after the execution timeout,
so a runner has time to time the command out and send what it made.

## Parcels

Patterns are relative to the passenger's working directory and anchored there. `*` stays in one directory,
`**` crosses them, and a directory name alone matches nothing (write `dist/**`). Only regular files
are taken; links are neither followed nor sent. The coordinator hashes every upload, keeps at most
`limits.max_parcels_per_passenger` bytes and 1000 files per trip, and lists only what arrived whole
under a safe relative name. A trip has one upload in flight at a time (a second gets 429), and
each one has to finish within `limits.parcel_upload_timeout_seconds`. `client::download_parcel` writes under the directory you name, never
through a link, never over a file, and only once size and sha256 match.

## Retention

After `limits.retention_days` a trip that is over (or was replaced by a retry) loses its output,
report and parcels, and luggage nothing newer or unfinished uses are deleted. Passenger records stay.
When everything kept is over `cleanup.state_dir_ceiling`, luggage and then results go earlier, oldest
first and only as many as needed, but never a result younger than 24 hours
("State directory ceiling" in [OPERATIONS.md](OPERATIONS.md)).
A retry of a passenger whose luggage is gone is refused with `luggage_expired`; submit it again.
Running, queued and `outcome_unknown` passengers are never touched. Services are removed only when this
journal knows them and their trip is over; secrets only when they carry this fleet's labels and the
service's name.
