# Running a devq pool: what it guarantees and what it doesn't (#419)

Setup is in [INSTALL.md](INSTALL.md), how Swarm's states are read in [SWARM.md](SWARM.md).

## Dedicated workers

A dedicated worker is a machine, or a VM with fixed CPU and memory, whose only load is this Swarm. On one:

* Every job reserves exactly what it is limited to, so Swarm never places more than the node's declared CPU and memory. A profile may set `reserve_memory` below its `memory` (the limit stays the OOM ceiling, swap stays 0), as deep as `pool.max_memory_overcommit` allows (default 1.0, no overcommit). With an overcommit above 1 and ten runs of a profile on record, a job that sets no reserve gets the p95 of their peak memory plus 25%, never below the overcommit floor.
* The runner reports each attempt's peak memory and CPU time. `status` and `list` show them, and `status` and a submit say how far under its reservation similar jobs stayed. `workers` names the resource that runs out first on a node, and `doctor` warns about a profile whose memory per CPU no eligible node can serve.
* A job gets no swap, a PID limit and `no-new-privileges`.
* What a job asks for that no eligible node could ever hold ends `unschedulable` instead of waiting.

That is a bound on declared reservations. Live load is only looked at where a node runs `busfactory --devq probe --node <swarm node id>` (in its guard service): the coordinator then stops placing new jobs on a node above `pool.max_io_pressure` (30), `max_cpu_pressure` (80) or `max_memory_pressure` (30), and `workers` says why. `server.reserve` takes a fixed slice off the coordinator's own node. That node is a control node: `pool.manager_takes_jobs` now defaults to `false`, so no jobs run on it. Setting it to `true` (or `role = "worker"` on that node) makes it a worker and is refused unless `server.reserve` is set, which breaks an existing config that relied on the old default of `true`: add the reserve or set the key to `false`. CPU is a quota, not a set of cores. Network isn't reserved at all. Disk is reserved only where you give a node a budget: `[nodes.mercury] disk = "80GiB"` (the node's `devq.host` label, its hostname or its id), and a job asks for disk with `--disk 10GiB` or a profile's `disk`, which is counted against that budget when it is placed, so the pool never places more than the budget holds. A job that asks for none reserves none. The budget is a scheduling reservation: Swarm has no per-service disk quota, so nothing stops a job writing past what it asked for. A node reports its free space through the node labels `devq.disk_free` and `devq.disk_total` (bytes, refreshed by a cron job on the manager, for example `docker node update --label-add devq.disk_free=$(df --output=avail -B1 /var/lib/docker | tail -1) <node>`), and a node below `limits.disk_floor_percent` (10) or `limits.disk_floor_bytes` (20GiB) of free space is shown as draining, with the numbers, and gets no new jobs until it recovers. `limits.max_disk` caps one job's request. On Docker Desktop and Colima the Docker disk is a fixed file inside a VM, so the host's free space says nothing about it: set the node's `disk` budget below the VM disk size, and refresh `devq.disk_free` from `docker system df` or `df` inside the VM.

## Node roles, reload and restart

A node can say `[nodes.<name>] role = "control"` or `"worker"`. The node the coordinator runs on is a control node unless its role says `worker`; a control node is never eligible, `pool.expected_workers` may not name one (a config error), and the coordinator never puts the node label back on it and takes the label off if it finds one. `doctor --devq` fails when the coordinator's node is eligible. It is a failure when `doctor` runs on the manager and only a warning from a client, because a client cannot see the coordinator's own role settings. Setup writes `role = "control"` for the manager.

`busfactory --devq node role <name> control|worker --why "..."` sets a node's role in the roster, from an operator token, and it takes effect at once. The roster role beats `[nodes.<name>] role` in the file: it is read from the journal at every start, so a role set with the command stays when the file says something else, and a reload never undoes it. Making a node `control` takes it out of the roster and drops its label; a `worker` role on the coordinator's node is refused without `server.reserve`, and also when the manager cannot be asked which node that is.

`busfactory --devq reload` (or SIGHUP) makes the coordinator re-read its config and apply `[pool]` (except `name`, `node_label`, `node_engines` and `manager_takes_jobs`), `[nodes]` (except roles), `[limits]`, `[profiles]`, `[images]` and `[cleanup]`. `[server]` changes, `pool.name` and the keys above keep their old values and are reported as needing a restart. The changed and restart-needed keys go to the coordinator's log and to a `config_reload` audit entry. Deleting a `[nodes.<name>]` table does not drop that node's role until a restart; it is reported as needing one. The command reads the config from inside the container (`/devq/config.toml`, or the path `--config` names inside it) and signals `devq-coordinator`.

`busfactory --devq restart --reason "<why>"` posts the reason to the audit (kind `restart_intent`, so it needs an operator token), then restarts the container. If the audit cannot be reached it prints a warning that the reason was not recorded and restarts anyway, because that is exactly when a restart is needed; the next start then shows as unexplained in `doctor`. The next start carries the reason in its `start` entry; a start without one shows up as unexplained in `doctor`. When `pool.restore_label = true` (the default is false) the coordinator takes the node label off a control node that still carries it after the drift grace period; the audit shows `label_drift` with `"control": true` in its detail, then `label_drop`. `node add` refuses a control node, since the label would only be removed again.

Seen on the live pool on 2026-12-23 (coordinator on HIGARA, config at the path in the container's `DEVQ_CONFIG`, so `reload` reads that and not `/devq/config.toml`). A SIGHUP after setting `pool.max_cpu_pressure = 79` and changing `server.worker_url` logged `reloaded the config changed=pool.max_cpu_pressure restart_needed=server.worker_url`, `audit` showed `config_reload` with `{"changed":["pool.max_cpu_pressure"],"restart_needed":["server.worker_url"]}` and no values, and the coordinator kept running with the old `worker_url`. Putting the file back and sending SIGHUP again logged `changed=pool.max_cpu_pressure` with nothing left in `restart_needed`, and `audit` showed the matching entry. On the same pool `workers` shows HIGARA as not eligible (`pool.manager_takes_jobs is false and the coordinator runs here`), the audit has `node_out`, `label_drift` (`"control": true`) and `label_drop` for it, and no job has run there since the coordinator started on the build with roles. The setup flow's image step sends SIGHUP and never `docker restart`; `executor_577` counts four HUPs and no restart. A restart with `--reason` was not run live because the pool never went quiet for two minutes in 47 minutes of watching.

## Shared hosts

On a machine that also does other work, treat all of this as best effort. Swarm doesn't see processes it didn't start, so a busy desktop can still run a node out of memory with every reservation honoured on paper. A guard service (`devq.guard=true`, see INSTALL.md) takes its reservation off what devq offers, but it only holds numbers back: it can't stop anything else from using the memory. If you need predictable results, use a dedicated worker or a VM with its own limits.

## When something breaks

| What | What devq does | What you do |
|---|---|---|
| coordinator killed or restarted | accepted jobs are in the journal; running containers carry on; the new one adopts services by name | restart it. A client that got no answer repeats with the same `--idempotency-key` |
| killed while source was uploading | no job exists; the half upload is deleted on start | submit again |
| killed between stopping a job at a deadline and writing that down | `outcome_unknown` | check the job's effects, then retry if you want it |
| manager unreachable | submissions queue, nothing is placed or concluded, `health` and `workers` say unhealthy | fix the manager. There is no local fallback |
| worker unreachable | the job reads `outcome_unknown`; nothing reruns it | wait for the worker, or `retry --acknowledge-unknown` |
| cancel while the worker is unreachable | stays `cancel_requested`: the container may well still be running | wait for the worker |
| a finished service that won't go | tried again each pass; other jobs carry on | look at the manager's log |
| the journal disk is slow, or passes keep running long | a pass follows running jobs first, then places queued ones, then does housekeeping (retention, expired removals, image pulls, node membership, sweeps) while it stays inside `limits.pass_budget_ms` (2000); what is left waits for the next pass, oldest first, and at least one housekeeping step runs every pass. While three passes in a row take over 5 s, nothing new is placed and `queue` and `status` say `held: control plane degraded (...)`. It lifts by itself on the first pass that is back under 5 s. A slow but working journal is only warned about (the coordinator log reports the p99 of its synced writes once a minute) and never stops placement | check the journal volume with `busfactory doctor --devq`; the slow-pass warning in the coordinator log names the slowest phase |

devq never runs a command twice unless the job asked for retries (`--retries N`, at most `limits.max_auto_retries`, default 2, never above 5), and never after an unknown outcome. Only `infrastructure_failed` is retried by itself, and `timed_out` only with `--retry-on timed_out`; `failed` and `cancelled` never are. Each retry waits 30 s, 60 s, 120 s (with jitter), prefers another node, and the pool retries at most `limits.max_auto_retries_per_hour` times an hour (default 20), holding the rest as `queued` with the reason in `status`. A manual `retry` does not count against the automatic budget, and a job stops at 50 attempts.

## Security boundary

* Clients authenticate with a bearer token from a file only the coordinator's account can read. A client that isn't an operator sees and manages only its own jobs.
* Off loopback the listener refuses to start without TLS.
* Each attempt's runner has its own token. It opens that attempt only and stops working when the attempt is over. The job can read it, so a hostile job can lie about itself, not about anybody else.
* Only services this journal knows, with this pool's labels, are ever removed. Another pool's, another state directory's and unlabelled services are left alone.
* Whoever can talk to the Swarm manager's API owns the cluster. Only the coordinator should.
* Jobs have whatever network their node has, and devq is not a sandbox for source you don't trust.

Keep `server.state_dir` private and back it up as one piece: the journal, `tokens.json` and `runner.key` belong together.

## Cleanup

A service is removed after its output and result are journalled, and its secrets with it. Half uploads go when the coordinator starts. Output, reports and artifacts expire after `limits.retention_days`; job records stay. Each job record also carries `freed_bytes`, what the node gave back when the task's container and anonymous volumes were removed.

The worker hosts' image stores are cleaned too, through each node's Docker API, once `[cleanup.docker_hosts]` names how to reach them (node name to a `unix://` socket or a loopback `tcp://` address; anything else is refused, because the Docker API has no password, so forward a remote node's socket, for example over ssh). There is one free-space measurement and one floor, the ones above: a node below `limits.disk_floor_percent` or `limits.disk_floor_bytes` is already shown as draining, and every five minutes the coordinator also removes what the pool itself put on it until the shortfall is made up, oldest first: images of the pool's own runner repositories that are not approved and not in use (only repositories on a registry named in the reference, so a Docker Hub image such as `rust@sha256:...` is never a candidate), then the pool's exited or dead containers with their anonymous volumes, and only once their Swarm service is gone, since job output is read from the container. Each call to a node gives up after two minutes, and the workers list shows the last sweep of each node (`sweeps`: when, the shortfall, the bytes freed and how many things went). It never pauses a node and never puts one back (draining ends when the node's labels show room again). Once an hour it keeps the approved digests plus the last `cleanup.keep_last_images` used of the pool's repositories and removes the other ones. Images that are not the pool's runner images, dangling layers, other containers and volumes, and the build cache are never touched, because Docker cannot say who made them. Each job record carries `freed_bytes`, what its container and anonymous volumes gave back. The coordinator's own `state_dir` (logs, artifacts and snapshots) is held under `cleanup.state_dir_ceiling` by shortening retention until it fits. To get the 20% free rule, set `limits.disk_floor_percent = 20`. `tools/devq-lab/cleanup-580.sh` runs the Docker calls against a real Docker-in-Docker engine (arm64, Engine 29.10.1; transcript in `docs/devq/data/580-cleanup-*.log`): it listed only the pool's stopped containers, removed a task's container and anonymous volume (a volume already taken with its container counts as gone), swept an old pool image and a stopped pool container, and left an in-use pool image, an image and a container and volume that were not the pool's. Not tried: a node with a real full disk, rootless engines, Docker Desktop and Colima, amd64.

## What the lab showed

`tools/devq-lab/crash-419.sh` on 2026-12-08, host MARS (x86_64), two Docker-in-Docker nodes on Engine 29.10.1, Swarm sees 2 and 4 CPUs ([transcript](data/419-crash-20261208T065537Z.log)). All of it passed:

* The real coordinator was killed with SIGKILL while source was uploading, with 7 of 12 services created, while a job ran, while a job ended without it and during collection. No job was lost or made twice, and output showed up once.
* Twenty one-CPU jobs submitted at once all succeeded. The nodes' own events never showed more than 2 containers on the 2 CPU node or 4 on the 4 CPU node.
* A cut off worker's job read `outcome_unknown` and stayed there until an acknowledged retry. That retry started 0.4 s after the old container died, not next to it.
* A cancel the worker couldn't hear stayed `cancel_requested` until it could.
* With the manager paused for about 50 s a submission was accepted and held, and nothing was concluded.
* 48 containers started over the run, no attempt twice, no devq service left behind, and a service that wasn't devq's was still there.

### Baseline use

One `docker stats` sample while the twenty jobs spun a shell loop. These are observations on one busy host, not benchmarks.

| Node | Jobs sampled | CPU per job (limit 1 CPU) | Memory per job (limit 128 MiB) |
|---|---|---|---|
| 2 CPU | 2 | 69 to 72 % | 832 KiB |
| 4 CPU | 4 | 61 to 65 % | 832 to 836 KiB |

The jobs stayed under their limits here because the lab caps each node container below what Swarm sees (1.5 and 2.5 real CPUs), and the totals sit at those caps. So this shows that declared CPUs are not measured CPUs: a node that advertises more than it can deliver makes every job slower, and devq can't tell. How close a job gets to its own limit on an uncapped worker I haven't measured, and a shell loop says nothing about memory pressure.

## Known limits

* One coordinator per pool, no failover. The lock stops a second one on the same machine, nothing stops one elsewhere with its own state directory.
* A manager that accepts connections and never answers holds each coordinator pass until the Docker client's request timeout (two minutes by default). `workers` waits the same way. Submissions are still accepted.
* An `outcome_unknown` job can't be cancelled: `cancelled` would read as "it stopped" and let a retry run it again without asking. Once the manager has nothing of it (no service, no task record) it stops counting against `pool.max_outstanding_services` and `pool.max_accepted_jobs`, and stays listed as unknown. While the manager still holds its service, say because the worker is unreachable, it keeps its slot. If that worker is never coming back, retry the job, or `docker service rm` its service yourself.
* The memory that an unreachable worker made a removal doubtful is lost with the coordinator process (see SWARM.md).
* Only tried on a lab of two Docker-in-Docker nodes on one x86_64 host, Engine 29.10.1. No physical multi-host network, no arm64.


## Saved build caches per pull request

A job that carries a cache key (`--cache-key KEY`, or `--pr N --repo OWNER/NAME`, which makes a key from the repository name, N and a short hash of the full repository, so the same number in two repositories never shares a cache) mounts one Docker volume per node, `devq-keep-<owner>-<hash>`, at `/work`. The source and `target/` stay there between jobs, so cargo builds only what changed. Only one job runs per key at a time, the others wait in the queue and say which job they wait for. A profile can say `cache_key = "branch"`: a job on that profile with no `--cache-key` and no `--pr` is keyed by the branch checked out in the workspace (and the repository's origin URL, so the same branch name in two repositories never shares), and runs unkeyed on a detached head. `status` shows a `cache` line, and `list` a CACHE column, with how the job started: `cold`, `warm`, `repaired` or `wiped`.

The runner keeps a marker in `/work/.devq/state.json`. A job that ends cleanly leaves it clean. A job that is stopped, runs out of memory or loses its runner leaves it dirty, and the next job drops cargo's `incremental` directories and stale locks first; a second dirty end in a row, or a different image, wipes `target/` and raises the generation. `--cache-reset` wipes on purpose.

A keyed job prefers the node that holds its volume. If that node is full it waits up to `[cache] affinity_wait_seconds` (120) and then starts cold elsewhere, and the old copy is removed. A node that is out, draining or cooling never holds a job back.

```toml
[cache]
affinity_wait_seconds = 120
idle_days = 7
max_bytes_per_node = "50GiB"

[cache.forge]
api_url = "https://api.github.com"
token_file = "/etc/devq/forge.token"
interval_seconds = 120
```

Every minute the coordinator removes copies idle longer than `idle_days`, and the least recently used idle copies of a node that is over `max_bytes_per_node`. A key with a job queued or running is never evicted. Removal needs the node in `[cleanup] docker_hosts`.

When the pull request ends, its whole cache goes. `busfactory --devq cache drop --pr N --repo OWNER/NAME --reason merged` (or `closed`) cancels the key's queued and running jobs, removes the volume on every node, retrying each pass until the node answers, and writes `cache_destroy_started` and `cache_destroyed` to the audit. Finished jobs and their logs stay under the normal retention. Submits on a key that is being destroyed are refused with a hint to retry, and a merged pull request cannot be submitted again. With `[cache.forge]` set, the coordinator asks the forge every `interval_seconds` with a read-only token and does the same; an error or an unclear answer never destroys anything.

`cache list`, `cache status KEY` and `cache drop KEY` show and remove keys by hand (a plain drop is refused while a job holds the key). `cache drop --forget-node NAME` (operators; the node's name or its swarm id, and it fails when nothing matched) forgets the copies of a node that is gone for good without asking it. A destroy lists every node's volumes for the key before it finishes and keeps going while one is left. A node that cannot be listed holds the destroy open for ten minutes from its start; after that the destroy ends anyway, with a `cache_destroy_unverified` audit entry naming the nodes it never saw. A forgotten node is skipped by every later destroy only while it stays away: once a ready or draining worker with its name (or the forgotten id) is back in the swarm, the mark is cleared and the next destroy lists it for leftovers like any other node. The destroy state lives only in the journal, so a coordinator restart in the middle carries on with the same grace clock. The coordinator makes, lists and removes the per-key volumes through each node's Docker API, so a node only takes part in saved caches when `[pool.node_engines]` or `[cleanup.docker_hosts]` names it (node name to a `unix://` socket or a loopback `tcp://` address) and `server.worker_url` is set. The live MARS pool has no `node_engines` or `docker_hosts` entry for MARS, so keyed jobs there run without a volume; this is the one thing to configure before they get one, and how the coordinator reaches the MARS Docker API (an ssh-forwarded loopback socket, or a TLS socket proxy) is an owner decision, because the Docker API has no password. The doctor check `cache-no-engine` warns when cache keys are in use and an eligible node has neither entry. The images that run keyed jobs need `/work` to exist and belong to uid 10001 (the Dockerfiles under `docker/` do this), because a new named volume takes the owner of the image's directory. `tools/devq-lab/keep-697.sh` proves the whole path on a Docker-in-Docker engine: transcript in `docs/devq/data/697-keep-lab-*.log` (arm64, Engine 29.10.1): a keyed job made its volume (cold, 6.5 s, cargo build of a small crate), a second job on the same key reused it (warm, 1.0 s), an unkeyed job got none, different keys overlapped while two jobs of one key did not, `cache drop --reason merged` removed the volume from the engine, and a coordinator killed in the middle of a destroy finished it after the restart. An unkeyed job's `devq-work-<attempt>` volume goes after its service: a removal that cannot finish yet (the task record is still listed) is retried on later sweep passes, and after a coordinator restart the first pass lists the pool's `devq.work` volumes (labelled with this pool and `devq.managed`) on every node in `node_engines` before it lists services, and drops the ones no live service belongs to; an in-use volume is left and tried again, and an engine that does not answer within ten seconds is left alone for a growing pause (5 s up to 5 min). A pass with nothing pending asks the engines nothing. Not tried there: amd64, a second node, a TLS socket proxy. Saved caches need a per-key named volume, so a node whose `work_volume` has a `device` runs keyed jobs without one and the doctor check `cache-shared-volume` says so. Labelled volumes with no key behind them are removed by the sweep; the doctor checks `cache-leftovers`, `cache-over-budget` and `cache-destroy-pending` say when something needs a hand.
