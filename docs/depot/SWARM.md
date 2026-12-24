# The Swarm backend (#413)

`busfactory depot serve` talks to the Swarm manager that `DOCKER_HOST`, the current docker context or the local socket names. The rules it follows come from [ADR-I-001](ADR-I-001-swarm.md).

## What a pool needs

* A reachable manager. Anything else makes the pool unhealthy: jobs queue, and nothing runs locally.
* Workers on Docker Engine 29 or later with the pool's node label (`depot.enabled=true` by default). Older engines cannot turn swap off, so they are not eligible.
* For headroom, a reservation-only service per node with the service label `depot.guard=true`. What it reserves comes off that worker's capacity, so a job that only fits without the guard is `unschedulable`.

## How states are read

| Manager says | depot says |
|---|---|
| pending, "insufficient resources" or "no suitable node" | `pending_capacity` |
| `complete` | collect, exit code 0 |
| `failed` with `task: non-zero exit (N)` | collect, exit code N (137 is a suspected memory kill) |
| `failed` with anything else, `rejected` | `infrastructure_failed` |
| task on a node that is not `ready` | `outcome_unknown` |
| `shutdown`, `orphaned` | `outcome_unknown` |

depot picks the node itself. A job stays `queued` until depot's count (the node's capacity minus what Swarm reports reserved and what depot has already put there) has room, and the service is created with `node.id==<id>` next to the node label. Swarm's reservation is still the safety net, so nothing lands on a full node even when depot's count is off.

A stop is `service rm`, confirmed only once the manager has no task record left. Until then the job stays `cancel_requested`. If the task's worker is not ready when the removal is asked for, the stop stays unconfirmed until the worker answers. Which workers a removal waits for is journalled with the attempt and handed back to the backend when the coordinator starts, so a restart keeps waiting for the same workers. In the lab the record stayed for as long as the worker was paused.

What the coordinator decided to do with an attempt is journalled before it removes the service: `requeue` (a start timeout, the job goes back in the queue as a new attempt), `expire` (a queue timeout), `stop:<state>` (an execution timeout, a cancel, a job no node can fit, a task the node refused). A coordinator that dies between the removal and the result finishes the same decision after its restart, so the job ends the way it was going to and never reads `outcome_unknown` because of the restart. The node a start timeout puts on a cool-down is journalled with the time the cool-down ends. All the decisions of one pass go into one transaction, and their results into another.

A job that hasn't started by its queue timeout is removed and ends `timed_out` with `queue_timeout`, once the removal is confirmed. That is what ends an image pull from a registry that drops packets, which the engine never gives up on by itself (ten minutes in the lab). The default timeout is long (`limits.queue_timeout_seconds`, 4 hours), so set `--queue-timeout` when that matters.

Every job container runs with `no-new-privileges`. depot doesn't set a user or drop capabilities, so a job runs as whatever the image says with Docker's defaults: images are expected to set a non-root `USER`, as `docker/depot-rust/Dockerfile` does. In a pool with runners that user has to be uid 10001, because the attempt's two secrets belong to it and nobody else ([RUNNER.md](RUNNER.md)).

## Real Swarm tests

`tools/depot-lab/test-413.sh` builds `swarm_lab_413`, starts the two node lab from #410 and runs it next to the manager. It starts privileged containers, so it needs `DEPOT_LAB_PRIVILEGED_OK=1`. The last run, 2026-12-08 on Engine 29.10.1, passed all 8, `no-new-privileges` included: [transcript](data/413-lab-20261208T063304Z.log). The queue deadline for a pull that never ends is tested against the canned API only.
