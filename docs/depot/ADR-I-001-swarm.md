# ADR-I-001: depot places passengers with Docker Swarm replicated passengers (#410)

Status: **accepted, GO** (2026-12-08), for buses on Docker Engine 29. The evidence is a two bus dind lab,
written up in [spike-410.md](spike-410.md).

## Context

depot (#409) runs builds and tests from a local worktree on whichever machine has room. The spec is firm that
depot does not grow its own placement algorithm: Swarm places one-shot passengers against resource seat reservations, and
depot adds the passenger records, the source transport and the clients. Before building on that I wanted to see Swarm
actually do it, and to know where it does not.

## Decision

* One Swarm service per trip, `replicated-passenger`, one replica, `restart-condition none`, reserve equal to
  limit for CPU and memory, **swap set to 0**, a PID limit, `--init`, the image by digest.
* Name `depot-<fleet>-<passenger>-a<trip>`, labels `depot.managed=true` and `depot.fleet`, constraint
  `node.labels.depot.enabled==true`.
* The coordinator collects the outcome and logs before it removes a service, and never updates one.
* Headroom comes from a seat reservation-only guard service per bus, or a bounded VM.
* The Docker API goes through `bollard` 0.22.0. The docker CLI adapter is not needed.
* "Never fits" is depot's own call, from each eligible bus's capacity minus its guard.
* Since #590 depot also picks the bus: priority then submission order, highest placement score (room left minus measured pressure), and a later passenger only goes
  first when it can't delay the head of the queue. The service is pinned with `node.id==<id>`, and Swarm's
  seat reservation still stops anything landing on a full bus.
* The supported engine is Docker 29 (tested: 29.10.1, API 1.57).

## What had to hold

| Invariant | Experiment | Result |
|---|---|---|
| Nothing is placed beyond a bus's declared capacity; the rest waits | `e20`, `e30` | held |
| A waiting passenger starts when capacity frees up, with no resubmission | `e20` | held |
| CPU, memory and PID limits are enforced | `e40`, `e50` | held; swap needs `--memory-swap 0`, which works |
| Exit codes and failures are visible from the manager | `e50`, `e55` | held, with the two traps below (OOM, lost container) |
| Logs can be read from the manager before removal | `e60` | held; rotation drops old lines without saying so |
| A passenger is never run twice on its own | `e50`, `e80`, `e85` | held: failing passenger, manager restart, manager outage, bus unreachable, bus restart |
| Cancellation can be confirmed, or honestly reported as uncertain | `e70` | held, see rule 6 |
| A removed passenger's seat reservation is not handed out while it still runs | `e70` | held: the next passenger started after the old container died |
| A seat reservation-only guard limits what lands on a bus | `e10` | held |
| bollard builds on Rust 1.89 and drives a replicated passenger | `build-probe.sh`, `e45` | held |

## Rules depot has to follow

These come from what Swarm did in the lab. None of them needs a scheduler of our own.

1. **Set swap to 0.** By default a 128 MiB passenger also had 128 MiB of swap. The API field is
   `TaskSpec.Resources.SwapBytes`. A bus whose engine cannot do this is not eligible.
2. **Never update a service.** A label-only update ran a finished passenger a second time.
3. **A create error means "unknown".** One create came back `DeadlineExceeded` and the service existed and
   ran. Look it up by name first. A second create with the same name is refused with 409.
4. **Work out `unschedulable` itself.** "Full right now" and "never fits" both read
   `no suitable node (insufficient resources on 2 nodes)`. Constraint mismatches read differently. A missing
   image ends as `rejected`.
5. **Collect before `service rm`.** Logs go with the service. With rotation at 2 x 64 KiB, 955 of 20000 lines
   were left and nothing said so, so the runner has to ship its own logs and count what it drops.
6. **Cancel is `service rm`, then watch the task id.** `--replicas` is refused on a passenger. After the removal
   the task record stayed (`running`, desired `remove`) until the container was gone, then disappeared. Keep
   the task id before removing, and report `cancel_requested` while the record exists. If the bus is not
   `ready`, treat a stop as unconfirmed.
7. **Check the node, not only the task.** With the bus unreachable the manager marked the node down and the
   task still read `running`. That is `outcome_unknown` territory.
8. **Do not trust an exit code on its own.** It reads 0 on a running task. After a bus restart the task was
   `failed` with exit code 0 and `No such container`. Only `complete`, or `failed` with
   `task: non-zero exit (N)`, carries the command's exit code; anything else is infrastructure.
9. **An OOM kill shows as exit 137 only.** The `OOMKilled` flag stays on the bus. The runner can read
   `oom_kill` from its own cgroup when the command is its child.
10. **Be patient.** On a loaded host a task sat in `preparing` for over a minute, and a container with a 30 s
    grace period died 38 s after the first signal.

## Consequences

* The Swarm backend (#413) can be built on bollard, with deterministic names for reconciliation.
* The coordinator needs bus status as an input to passenger state, not just task status.
* Hosts on an older engine have to be upgraded before they can be buses, unless someone qualifies them.
  The machine that hosted the lab runs 26.1.5 outside the nested daemons.
* The passenger runner (#416) is a Linux binary baked into approved images, which reaches the coordinator from the
  default bridge network (a passenger with no `--network` could reach an address outside its bus) and gets its
  credential from a Swarm secret (mounted read-only at `/run/secrets`).

## Alternatives

1. **Our own placement loop over plain containers on each host.** Full control over admission (it could look
   at real memory pressure), but it is the competing scheduler the spec rules out, and it needs a driver or a
   socket on every bus.
2. **Nomad or Kubernetes.** Both have first-class batch passengers. Both are a second cluster to run, for a tool
   meant for a handful of development machines that already have Docker.
3. **Docker CLI instead of bollard.** Exactly the behaviour the operator sees, at the cost of parsing text and
   a CLI binary next to the coordinator. bollard did the passenger, so I am not taking this.

## Verdict

**GO.** Every invariant held on Engine 29.10.1, and each surprise has a rule above that stays inside "Swarm
places, depot keeps records".

Not verified, so none of it is claimed:

* Engine 26.1 or any engine other than 29.10.1.
* Real hosts: networking on 2377, 7946 and 4789, real per-bus memory, a real machine dying, ARM64.
* Partitions longer than about a minute, and what happens to a cancel while the bus stays away.
* Swap set to 0 through bollard (checked through the CLI only), and the PID limit through bollard.
* Why the task lost its container across the bus restart; it may be a dind effect.
* The runner and its image (#416).
