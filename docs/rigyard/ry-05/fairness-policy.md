# RY-05: the fairness and admission policy

This is the policy I wrote before any scheduling code. The simulator checks it, and the ledger runs the same pure function (`plan`) the simulator drives, so the dispatcher cannot drift from what was checked. Evidence kinds: INSPECTED (source at a pinned commit), TESTED (depot job id in README.md), PROPOSED (this text until a test names it), UNKNOWN.

## What admission answers

"May this job start now, on which physical host, and if not, why not." One answer per call, the same answer for every client process, and always a reason a person can read. No clock is read: every call takes `now` in ticks, and the simulator moves it by hand. Nothing here is a timing.

## The ledger

* One entry per physical host, keyed by the machine id the probe reports. Names (rig names, DNS names, tailnet names) are aliases that point at an entry. Two aliases that probe to the same machine id share the entry, so they can never be counted twice. An alias that was never probed points at nothing, and a job aimed at it waits with the reason "no probe from X yet".
* An entry holds what the last probe said (CPU, RAM, GPUs, named exclusive devices, labels), the limits in force (slots, headroom for interactive work, longest accepted probe age) and the live reservations.
* Every change is one SQLite `BEGIN IMMEDIATE` transaction, so any number of client processes can write the same file and see one order. A reservation records what was in force when it was granted (`limit_in_force`, `running_before`, CPU, RAM and GPUs already held, what was allowed). `check()` replays the reservations in grant order and compares those numbers with what the replay says was running, so a race that let two clients decide from the same snapshot shows up as a number that does not match.
* The owner generation is a counter in the same file. Every write carries the generation its handle adopted at open and is refused with `Fenced` when the stored one moved on. `claim_generation` bumps it and fences every other open handle. RY-08 decides who calls it and when. RY-05 only guarantees that a fenced handle changes nothing.
* A reservation is held until `release` is called for it. Nothing here expires a reservation by time, because an expiry never proves that a process ended (EPIC, gate R). RY-08 and RY-09 decide what a held reservation of a vanished client means.

## Probes

* A probe is a measurement with its own `taken` tick. A probe older than `max_probe_age` ticks blocks new reservations, and the reason says so with both numbers. A fresh probe resumes admission.
* A failed probe is recorded with its reason and blocks new reservations until a successful one arrives. It is never read as "the old numbers still hold".
* A probe older than the one stored is ignored, so out of order delivery cannot bring back old numbers.
* Running work is never touched by a stale or failed probe.
* The numbers a probe reports are capacity only. RY-05 does not use measured free memory, because the memory of its own jobs is already in it (UNKNOWN until RY-06 has cgroup accounting).

## Impossible and busy

* Impossible is judged against a fresh probe and the limits in force: a label the host lacks, a device it lacks, more GPUs than it has, more slots than the limit, more CPU or RAM than the host has after headroom. The refusal names every constraint that fails and the host it failed on. A job with no host named is refused only when every known host refuses it.
* Busy means it would fit an empty host. It waits, with the first of these that applies: slot limit (or paused at limit 0, or over the limit after a reduction), CPU, RAM, GPUs, a device held by another job, or held for an aged job.
* Blocked means the host cannot be judged: never probed, stale, failed, or no host known at all. It waits, and the reason says which.
* A reduction can make a queued job impossible (a lowered headroom ceiling, a lowered slot limit below what it needs). It is refused at the next round with the constraint named. A slot limit of 0 is a pause, not a refusal.

## Live reduction

`set_limits` takes effect at once for new starts. Reservations already granted are not changed, not counted twice and not ended. While slots in use are at or over the new limit nothing new starts on that host, and the wait reason reads "limit is 1, 2 slots in use". The same holds for CPU and RAM headroom.

## Order inside one round

1. A ticket is aged once it has waited `aging_ticks`. Aged tickets go first, oldest first. Their priority does not matter.
2. Then higher priority first.
3. Then small before large. Small means CPU and RAM both at or under the small thresholds (a short check). Anything else is large.
4. Then the least used project, then the least used principal inside it, then the least used agent inside that. Usage is the sum of the weights of what each key had admitted. The weight of a job is the largest of its slots, its CPUs rounded up and its GiB rounded up, so a 6 GiB job counts six times a 1 GiB one.
5. Then submission order.

A key that has nothing queued and comes back is raised to the lowest usage among the queued keys at the same level (project, principal or agent), so being away does not bank credit. That adjustment happens in `submit`, inside its transaction.

Each ticket is judged in that order. An admitted ticket takes its resources at once, so the next ticket sees them gone. A ticket that does not fit does not stop the ones behind it, with one exception: an aged ticket that waits for capacity on a host closes that host to every other ticket for the rest of the round (reason "held for ..."). Running work finishes, nothing new starts there, and the aged ticket fits as soon as the work that was already running is gone.

## The starvation bound

Let A be `aging_ticks`, D the longest run of any job in ticks, and q the number of tickets enqueued before the ticket that are still unstarted when it ages. Assume one host, a fresh probe, unchanged limits, and a request that is not impossible. Then the ticket starts at most `A + (q + 1) * D` ticks after it was enqueued.

Why: nothing enqueued later can pass it once it is aged (aged tickets go oldest first), and the only tickets ahead are the q older ones. While the first aged ticket waits, nothing new starts, so after at most D ticks everything that was running is done and it fits. The next one then waits behind work that started no later than that moment, again at most D, and so on. The simulator checks the bound on the 20 client trace, on a stream of small jobs against one large job, and on random workloads, and it checks that with aging switched off the large job does not start (a negative control).

What it costs: while an aged ticket drains a host, capacity sits idle. That is the price of the bound, and `aging_ticks` is the dial.

## Defaults (PROPOSED)

Aging 120 ticks, small means at most 1 CPU and 2 GiB, probe age limit 60 ticks, headroom 1 CPU (hosts with 4 or more CPUs) and one eighth of the RAM, slots equal to the CPU count. A tick is a second when a real clock is wired in. These numbers come from reasoning, not from a measurement, and the timed phase is where they get checked.

## What this does not do

No process launching or cgroups (RY-06), no remote dispatch (RY-11), no duration prediction, no per team quotas or de-duplication (RY-18), no disk or pid accounting, no lease or expiry of reservations.
