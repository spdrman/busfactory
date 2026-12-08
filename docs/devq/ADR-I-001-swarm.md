# ADR-I-001: devq places jobs with Docker Swarm replicated jobs (#410)

Status: **proposed, no verdict yet.** The lab has not run, so nothing below counts as confirmed.

## Context

devq (#409) runs builds and tests from a local worktree on whichever machine has room. The spec is firm that
devq does not grow its own placement algorithm: Swarm places one-shot jobs against resource reservations, and
devq adds the job records, the source transport and the clients. Before building on that I want to see Swarm
actually do it, and know where it does not.

## Decision (to be confirmed by the spike)

* One Swarm service per attempt, `replicated-job`, one replica, `restart-condition none`, reserve equal to
  limit for CPU and memory, a PID limit, `--init`, the image by digest.
* Name `devq-<pool>-<job>-a<attempt>`, labels `devq.managed=true` and `devq.pool`, constraint
  `node.labels.devq.enabled==true`.
* The coordinator collects the outcome and logs before it removes a service, and never updates one.
* Headroom comes from a reservation-only guard service per node, or a bounded VM.
* The Docker API goes through `bollard`; a thin docker CLI adapter only if the probe fails.
* "Never fits" is devq's own call, from each eligible node's capacity minus its guard.

## What has to hold for a GO

| Invariant | Experiment | Result |
|---|---|---|
| Nothing is placed beyond a node's declared capacity; the rest waits | `e20`, `e30` | not run |
| A waiting job starts when capacity frees up, with no resubmission | `e20` | not run |
| CPU, memory and PID limits are enforced | `e40`, `e50` | not run |
| Exit codes and failures are visible from the manager | `e50` | not run |
| Logs can be read from the manager before removal | `e60` | not run |
| A job is never run twice on its own (failure, manager restart, worker loss) | `e50`, `e80`, `e85` | not run |
| Cancellation can be confirmed, or honestly reported as uncertain | `e70` | not run |
| A reservation-only guard limits what lands on a node | `e10` | not run |
| bollard builds on Rust 1.89 and drives a replicated job | `build-probe.sh`, `e95` | 0.22.0 builds on 1.89.0 (clippy clean); driving a job not run |

## Consequences

To be written from the results.

## Alternatives

1. **Our own placement loop over plain containers on each host.** Full control over admission (it could look
   at real memory pressure), but it is the competing scheduler the spec rules out, and it needs an agent or a
   socket on every worker.
2. **Nomad or Kubernetes.** Both have first-class batch jobs. Both are a second cluster to run, for a tool
   meant for a handful of development machines that already have Docker.
3. **Docker CLI instead of bollard.** Fewer crates and exactly the behaviour the operator sees, at the cost
   of parsing text and a CLI binary next to the coordinator. This is the fallback.

## Verdict

**GO / NO-GO: pending.** A GO needs every row above to pass or to have a named workaround that does not need a
scheduler of our own. A conditional result or a NO-GO stops the Swarm-specific work until it is settled.
