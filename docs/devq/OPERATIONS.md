# Running a devq pool: what it guarantees and what it doesn't (#419)

Setup is in [INSTALL.md](INSTALL.md), how Swarm's states are read in [SWARM.md](SWARM.md).

## Dedicated workers

A dedicated worker is a machine, or a VM with fixed CPU and memory, whose only load is this Swarm. On one:

* Every job reserves exactly what it is limited to, so Swarm never places more than the node's declared CPU and memory.
* A job gets no swap, a PID limit and `no-new-privileges`.
* What a job asks for that no eligible node could ever hold ends `unschedulable` instead of waiting.

That is a bound on declared reservations. Nothing looks at live load, and CPU is a quota, not a set of cores. Disk and network aren't reserved at all.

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

devq never runs anything twice by itself. A retry is always somebody asking, and an unknown outcome has to be acknowledged.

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

The worker hosts' image stores are cleaned too, through each node's Docker API, once `[cleanup.docker_hosts]` names how to reach them (node name to a Docker host URL). Every five minutes the coordinator checks each node's free space against `cleanup.free_floor_percent` (20). Below it, it removes in this order: images that are not approved and not in use, the build cache, stopped containers the pool created, unused volumes the pool created. It stops as soon as there is room and logs what it removed. If that is not enough the node is paused and carries the label `devq.disk_full=true` until it recovers. Once an hour it also keeps the approved digests plus the last `cleanup.keep_last_images` used and removes the rest, with build cache older than `cleanup.build_cache_max_age_hours`. It never removes the registry, the guard image or an image a running task uses. The coordinator's own `state_dir` is held under `cleanup.state_dir_ceiling` by shortening retention until it fits.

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
