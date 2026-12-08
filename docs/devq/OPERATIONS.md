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

A service is removed after its output and result are journalled, and its secrets with it. Half uploads go when the coordinator starts. Output, reports and artifacts expire after `limits.retention_days`; job records stay.

## Known limits

* One coordinator per pool, no failover. The lock stops a second one on the same machine, nothing stops one elsewhere with its own state directory.
* A manager that accepts connections and never answers holds each coordinator pass until the Docker client's request timeout (two minutes by default). `workers` waits the same way. Submissions are still accepted.
* An `outcome_unknown` job can't be cancelled. If its worker never comes back, it stays unknown, and counts against `pool.max_outstanding_services`, until you retry it.
* The memory that an unreachable worker made a removal doubtful is lost with the coordinator process (see SWARM.md).
* Only tried on a lab of two Docker-in-Docker nodes on one x86_64 host, Engine 29.10.1. No physical multi-host network, no arm64.
