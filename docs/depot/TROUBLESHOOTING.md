# depot troubleshooting (#423)

Start with these two. Every check in `doctor --depot` has a stable id and prints the command that fixes it under the line (`fix [id]: ...`, and in the JSON as `id` and `fix`). `busfactory doctor --depot --fix <id>` runs the fix when it is a reversible change that touches no job (today `discovery`, which sets `client.url` to the published address and records it in the audit trail as `doctor_fix`, or in `doctor-fixes.log` next to the config when the coordinator cannot take the entry); for any other id it prints the command and exits non-zero. `doctor` says more on the manager (there, run it as in [DEPLOY.md](DEPLOY.md) step 7).

```sh
busfactory doctor --depot
busfactory depot status <job> --json
```

| What you see | Likely cause | What to do |
|---|---|---|
| exit 202, coordinator unreachable | service down, wrong `client.url`, firewall on 8787 | check the service and the port; nothing ran |
| exit 202, token refused | wrong or missing `client.token_file` | compare with the coordinator's tokens file |
| TLS error from the client | `client.ca_file` missing, or the certificate doesn't name the host in the URL | reissue with the right `subjectAltName` |
| exit 201 | bad flags, unknown profile or image alias, request over a limit | the message names it |
| coordinator won't start off loopback | no `server.tls_cert` and `server.tls_key` | add both |
| "state directory belongs to pool" or a lock error | wrong `state_dir`, or a second coordinator | run one per pool |
| no eligible workers | node not labelled, not ready, or older than Engine 29 | `doctor` gives the reason per node |
| `unschedulable` | the job is bigger than any node after its guard | ask for less, or add a bigger node |
| `pending_capacity` for long | nodes are full | `busfactory depot workers`, cancel what shouldn't be there |
| stays `starting` or queued, never ends | the registry can't be reached, see below | fix the registry, or cancel |
| `infrastructure_failed` right away | image missing or rejected | check the digest exists and every node trusts the registry |
| `outcome_unknown` with `runner_report_missing` | image without `depot-runner`, workers can't reach `server.worker_url`, or the coordinator was away longer than `limits.report_retry_seconds` | check both from a node; the report may still arrive within `limits.report_grace_seconds` |
| `outcome_unknown` | worker lost or unreachable | find out what it did, then `retry --acknowledge-unknown` |
| exit 137, `oom` | over the memory limit | use a bigger profile |
| required artifact missing | the pattern is anchored at the job's directory, and a bare directory matches nothing | write `dist/**` |
| output says truncated | over `max_log_per_job`, or the runner lost the coordinator | write big logs to an artifact |
| cancel stays `cancel_requested` | the manager can't confirm the task is gone, often an unreachable node | bring the node back |
| an agent says the command wasn't run | a routed command and depot failed | fix depot; see [ROUTING.md](ROUTING.md) |

## A registry that can't be reached

If the registry address silently drops packets, the engine keeps pulling and never gives up. In the lab such a task had reached **no final state after ten minutes**. The job just sits there.

Two things end it: `busfactory depot cancel <job>`, or the queue timeout. The default is 4 hours, so pass `--queue-timeout 15m`, or lower `limits.queue_timeout_seconds` in the coordinator's config. Routed commands can't pass the flag, so the coordinator setting is the one that covers them. A registry that answers "no such image", or refuses the connection, fails quickly instead.

Check from the node, not from your machine:

```sh
docker pull manager.lan:5000/depot-rust@sha256:<digest>
```

## Looking at the engine

These only read, on the manager:

```sh
docker node ls
docker service ls --filter label=depot.managed=true
docker service ps --no-trunc <service>
journalctl -u depot
```

Don't update or remove depot's services by hand while the coordinator owns them; cancel the job instead. The one exception is an `outcome_unknown` job on a worker that's never coming back, see the known limits in [OPERATIONS.md](OPERATIONS.md).
