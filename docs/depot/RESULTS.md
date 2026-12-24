# Logs, results, artifacts and cleanup (#417)

## Turning runners on

Set `server.worker_url` to the `https://` address workers reach the coordinator at, and
`server.worker_ca` to the CA file when the certificate isn't from a public one. Every approved image
then has to carry `depot-runner` (see [RUNNER.md](RUNNER.md)). Without `worker_url` the job's argv is
the container's command, the engine's exit code is the result, and a job with a required artifact
can't succeed.

Each attempt gets its own token, made from a key in `<state>/runner.key`. It opens that attempt's
endpoints only, and stops working when the attempt is over.

## Output

Chunks are numbered from 1 per attempt. Read with `logs?cursor=N` and pass `next_cursor` back.
`eof` means the job is settled and you have everything there is. `truncated` means something is
missing: the job went over `limits.max_log_per_job`, the runner lost the coordinator, or the log
expired. Output is in the journal before the service is removed. When the runner never sent any, the
engine's own copy is kept instead.

## How an attempt ends

| The coordinator has | State | Notes |
|---|---|---|
| report: exit 0, nothing missing | `succeeded` | not if the engine says the container failed |
| report: non-zero exit or a signal | `failed` | `command_exit_code` is the command's |
| report: exit 0, a required pattern matched nothing | `failed`, `artifact_missing` | |
| report: exit 0, a required file couldn't be sent | `infrastructure_failed`, `artifact_missing` | the message says why |
| report: timed out | `timed_out` | |
| report: cancelled, and nobody asked | `infrastructure_failed` | |
| no report, but a signed report line in the container's output | what that report says | the coordinator reads the last lines of the service's logs before it removes the service |
| no report and no line, container over | `outcome_unknown`, `runner_report_missing` | never a success, never `infrastructure_failed`; a report that still arrives within `limits.report_grace_seconds` settles it |
| report, then the worker or service is lost | what the report says | |
| no report, worker or service lost | `outcome_unknown` | |

`oom` is `proven` when the runner saw the kernel's kill count go up in its cgroup, and `suspected`
for exit 137 or SIGKILL without that.

The coordinator only stops a runner itself `limits.report_retry_seconds` after the execution timeout,
so a runner has time to time the command out and send what it made.

## Artifacts

Patterns are relative to the job's working directory and anchored there. `*` stays in one directory,
`**` crosses them, and a directory name alone matches nothing (write `dist/**`). Only regular files
are taken; links are neither followed nor sent. The coordinator hashes every upload, keeps at most
`limits.max_artifacts_per_job` bytes and 1000 files per attempt, and lists only what arrived whole
under a safe relative name. An attempt has one upload in flight at a time (a second gets 429), and
each one has to finish within `limits.artifact_upload_timeout_seconds`. `client::download_artifact` writes under the directory you name, never
through a link, never over a file, and only once size and sha256 match.

## Retention

After `limits.retention_days` an attempt that is over (or was replaced by a retry) loses its output,
report and artifacts, and snapshots nothing newer or unfinished uses are deleted. Job records stay.
A retry of a job whose snapshot is gone is refused with `snapshot_expired`; submit it again.
Running, queued and `outcome_unknown` jobs are never touched. Services are removed only when this
journal knows them and their attempt is over; secrets only when they carry this pool's labels and the
service's name.
