# The driver contract, as built (#920)

This is the page for whoever writes the next driver. It says what the code in `crates/busfactory-depot-core/src/driver.rs` does today, not what the EPIC planned. Where the two differ I say so. The scheduler (the coordinator) owns the queue, admission, reservations, heavy seats, the disk budget, the bench rule, the roster, timeouts, retries, the journal, the blob store and the API. A driver starts one job on one named bus, says what state it is in, hands over its output and files, stops it with proof, says what the bus can hold, and cleans up what it made. A driver never queues, never picks a bus, never retries and never decides an outcome.

Two drivers exist: `SwarmDriver` (`crates/busfactory-depot/src/swarm.rs`, behind the `driver-swarm` cargo feature) and `FakeDriver` (`crates/busfactory-depot-core/src/fake.rs`). The coordinator holds one `Arc<dyn Driver>`. The config key that picks a driver per bus is D2.1 (#926) and does not exist yet, so every bus reports the driver of the fleet.

## Contract version

`CONTRACT` is one integer, read from the const in `driver.rs` (it is 2 since D1.3b changed the C04 row and the chunk wording, so read the const and not this page), and each driver reports the one it was built against in `Capabilities.contract`. `busfactory doctor --depot` prints it per driver. D1.5 added `Capabilities.name` (what `depot buses`, `depot status`, the audit rows and the pass report show) and I did not raise the number for it, because no driver lives outside this workspace and nothing reads the number to refuse a driver yet. The rule for later is the EPIC's: a change to the trait or to a promise in this page raises it in the same PR as the suite case that pins the new behaviour.

## The trait

All calls are a plain request and answer keyed by the launch name, with no callback into the scheduler. `Driver` is object safe through `async_trait`.

| Method | Required | What it promises |
|---|---|---|
| `capabilities()` | yes | a plain struct, read at admission, see the table below |
| `health()` | yes | `Ok(text)` when the executor answers, `Unavailable` when it does not |
| `readings()`, `take_slowest_call()` | no | call count, slowest call, stale reads, jobs not listed yet, placement wait. The pass report keeps the count and the slowest call per driver |
| `buses()` | yes | one `BusInfo` per bus: totals, what is reserved (`None` when the driver cannot see it), availability, platform, GPUs, why a bus is not eligible |
| `fleet()` | yes | buses and the observation of every job this fleet owns, in one read |
| `launch(&Launch)` | yes | start one job on `launch.bus`. `AlreadyExists` for a name that is there, `Rejected` for a job it cannot run, nothing created in both cases |
| `inspect(name)` | yes | `Ok(None)` when the name is not there, and also for a job this fleet does not own: a read never shows foreign work, and `NotOwned` belongs to the calls that would touch it (`launch` on a taken name, `stop`, `reap`) |
| `list_owned()` | yes | only this fleet's work, found by the four `depot.*` labels |
| `output(name, after_seq, max_bytes)` | yes | numbered chunks with no gap, order kept inside each stream, the bytes as written (line ends included), the same number always naming the same chunk. Nothing about order across streams or where a chunk ends |
| `tail(name, lines)` | no | the last lines, when the executor can give them |
| `collect(name)` | no | `Some(FinalReport)` for a driver that delivers by itself, `None` when the runner in the container delivers |
| `stop(name)` | yes | `Ok` only when the process is proven gone. Not there is `Ok` too. It never waits inside the call: it may answer `Ambiguous`, and the caller asks again, bounded by `stop_grace_ms`. Between a stop that was asked and its `Ok`, what `inspect` says about that name is the removal's doing and is never a result |
| `sweep()`, `reap(&Leftover)` | no | list and drop what the driver left behind, never before collection |
| `gate_bus(hostname, open)` | no | open or close a bus; a driver with no gate of its own answers `Ok` |
| `set_bus_roles(roles)` | no | the roster hands the driver its bus roles |
| `settle_work_volumes()` | no | drop the per-job work volumes of settled jobs |
| `prepare(image, bus)` | no | pre-pull; `Pulled` when the driver has nothing to prepare |
| `other_coordinator_services()` | no | names of another coordinator's services, so two coordinators refuse each other |
| `doubtful(name)`, `remember_doubtful(name, buses)` | no | the one Swarm-shaped leftover: buses whose answer was in doubt when a job was found |

The EPIC folded the seven health reads into one call; as built, `health()` still returns a string and `readings()` carries the numbers. The EPIC also planned a stable `code` next to every error message; `DriverError` has `kind` and `message` only.

## What a job is

`Launch` carries the fleet, the passenger (`ticket_id`) and trip ids, the trip number, the image by digest, the command, plain environment, CPU, memory, the memory a seat reserves, the pids limit, the platform, the bus the scheduler chose, secrets by reference (`SecretMount`, whose data is never serialised or printed), GPUs, cache mounts, binds, an optional manifest and blob directory for a driver that delivers by itself, a deadline, and three flags that say what the job needs beside the rest: `sidecars`, `nested_engine`, `quiet_host`. `Launch::name()` is the one place the launch name is built: `depot-<fleet>-<passenger>-a<trip>`. `Launch::labels()` are the four ownership labels, `depot.managed`, `depot.fleet`, `depot.passenger`, `depot.trip`.

A driver answers with an `Observation`: name, labels, a `TaskState`, the bus, the exit code, a message, whether it was OOM killed and which GPUs it got. The nine `TaskState` values map onto the passenger states like this: `Pending` is pending_capacity (no room, no suitable bus) or starting (image pull, other), `Starting` is starting, `Running` is running, `Complete` and `Failed` are collecting, `Rejected` is infrastructure_failed, and `Shutdown`, `Orphaned` and `Unknown` are outcome_unknown. The scheduler decides succeeded, failed, cancelled and timed_out itself: an exit code counts only inside a `FinalReport`, and a driver never turns silence or a transport error into a result.

## Capabilities

A driver declares what it cannot do. Admission takes what the job needs and keeps only the buses whose driver has it. No bus left and the passenger ends `unschedulable` with the capability named, before anything is launched. A driver that still gets a job it cannot do answers `Rejected` from `launch` and creates nothing (the Swarm driver checks `lacks(Needs::of(launch))` plus `own_queue`, C10 pins it).

| Field | Meaning | Who looks at it | Swarm | Fake |
|---|---|---|---|---|
| `name` | what the driver is called in `depot buses`, `depot status`, the audit and the pass report | the coordinator, per bus | `swarm` | `fake` |
| `contract` | the contract version it was built against | `doctor --depot` | 2 | 2 |
| `stop_grace_ms` | how long an unconfirmed stop counts as in progress before it counts as stuck | the removal watch | 120000 | 120000 |
| `delivery` | `Runner`: the runner in the container delivers output and files, `collect` answers `None`. `Driver`: the driver does it and `collect` returns the report | admission (a fleet with runners needs `volumes` and `secret_files` from a `Runner` driver) | Runner | Runner |
| `own_queue` | the executor may hold a pinned launch pending. Without it a launch must name a bus | `launch`, C10 | yes | yes |
| `bus_gate` | `gate_bus` does something | the roster | yes | yes |
| `reports_reservations` | `buses()` fills in what is reserved | placement | yes | yes |
| `gpus` | a job with `gpus > 0` | admission, `launch`, C10 | yes | yes |
| `sidecars` | a service next to the job (#879) | `launch`, C10. The coordinator never sets the need yet | no | no |
| `volumes` | cache and work volumes | admission, `launch`, C10 | yes | yes |
| `secret_files` | a secret as a file in the job | admission, `launch`, C10 | yes | yes |
| `hard_limits` | CPU and memory limits are enforced, not advisory | the report | yes | yes |
| `nested_engine` | a container engine inside the job (#882) | `launch`, C10. Never set by the coordinator yet | no | no |
| `quiet_host` | the bus can prove it is quiet for a timed run (#822) | `launch`, C10. Never set by the coordinator yet | no | no |
| `outlives_driver` | jobs keep running when the driver process dies | K3, C11 | yes | yes |

Capabilities are per bus through `Coordinator::set_bus_capabilities`, defaulting to the driver's. D2.1 fills that from the driver each bus is given.

## Errors

Five kinds, three classes and one more. The class is `DriverErrorKind::class()`, and launch and stop both go through it.

| Kind | Class | What the scheduler does |
|---|---|---|
| `Unavailable` | retryable | nothing happened and nothing is concluded; it asks again on a later pass |
| `Rejected`, `NotOwned` | fatal | nothing was created; the trip is refused with the message (`NotOwned` on a stop forgets the name) |
| `Ambiguous` | unknown outcome | `inspect` by name first. Found: adopt. Not found: quarantine, never a second launch |
| `AlreadyExists` | adopt | it is mine by name and labels, carry on |

An unknown outcome is never retried blindly, by a driver or by the scheduler. On stop, an unknown-class answer means asked and not proven: the scheduler keeps the reservation and asks again with a backoff that doubles up to a minute.

## When something fails

| Failure | What the contract says | Swarm today |
|---|---|---|
| the scheduler cannot reach the executor | `Unavailable`: place nothing, conclude nothing | manager unreachable, jobs run on |
| the answer to `launch` is lost | `Ambiguous`, `inspect` by name, never a second launch | create error with the service existing, adopted by name |
| the driver process dies | jobs of a driver with `outlives_driver` run on, the rest end unknown | services run on, the next coordinator adopts them by name |
| a bus is lost | `Orphaned`, outcome_unknown, the reservation is held until proof or a forced settle | node down while the task still reads running |
| two launches of one name | at most one job per name | 409 on the name, `AlreadyExists` |
| a late cancel | stop after the end changes nothing, the collected outcome stands | remove of a finished service is `Ok` |
| two coordinators | the second refuses to start | foreign service check, role lease |

## Quarantine and the ways out (D1.4)

When `launch` answers `Ambiguous` and `inspect` does not find the name (or fails), the trip goes to outcome_unknown with the typed intent `quarantine:launch`. It holds its seat: nobody is seated beside a job that may still land late, and nothing launches it a second time. The status reason now says how to get out. There are three ways:

* `busfactory depot cancel --force <passenger>` settles the trip as cancelled ("settled by force: the stop was not confirmed; check bus X for a leftover container of Y"). The seat is free as soon as the bus is silent for the depot, the audit gets a `cancel_force` row with who, the state before and why (and, since D1.5, the driver), and the name stays on the unremoved list so the sweep keeps asking the driver to stop it. If the bus comes back with the job still running and the stop unconfirmed, the reservation counts again until the stop is confirmed.
* `busfactory depot retry --acknowledge-unknown <passenger>` starts a new trip and accepts that the old one may have had effects. A retry right after a forced settle needs no acknowledgement.
* Wait. A job that shows up under that name later is adopted like any other.

Capability admission and the forced settle are D1.4 (#924, #872).

## One driver per bus (D2.1)

The coordinator holds one driver per name in the config and sends each launch to the driver of the bus it picked. The name of a driver is its `capabilities().name`. A bus belongs to the driver the config gives it (`buses.<name>.driver`, else `fleet.driver`, else `swarm`), and a driver's `buses()` only counts for the buses it owns. Anything that has a service name but no bus (output, tail, stop, inspect) goes to the driver that listed the service in the last pass, else to the driver of the bus the trip ran on.

A pass asks every driver for `health` and `fleet`, and merges the answers. A driver that fails holds back its own buses, which show as unknown with the reason, and the queue reason of a job that requires `driver:<name>` names it. The pass report adds up the driver calls and stamps the driver with the slowest call. Services of a driver that did not answer are not followed in that pass, so nothing is concluded about them.

After a restart each driver lists what it owns in its `fleet` observation and the coordinator joins it by name with the journal, as before. The driver generation (`meta.driver_generation`) goes up on every start for a driver that fences its start tickets with it.

## Cleanup and C15

`stop`, `sweep` and `reap` never run before collection, since Swarm drops the logs with the service. C15 pins what a driver leaves behind: after stop and sweep there is no volume, secret, container, stage or process of the job. The per-job work volume is the leftover, and named caches must survive: a cache volume is the next job's start, so `sweep` must not list one as a leftover and `reap` must not drop it (#823 was the leak, #697 the cache).

## The suite

`crates/busfactory-depot-conformance` runs the same cases against every driver through one fixture trait (`Fixture`: hand me a driver, finish a job with a code, break the link, kill the driver). `conformance_fake` runs it on the fake. `conformance_swarm` runs it on the Swarm lab, with `tools/depot-lab/test-413.sh` and `DEPOT_LAB_TEST=conformance_swarm`. A case a fixture cannot stage answers `Skipped` with a reason, never a pass.

| Id | Every driver must |
|---|---|
| C01 | launch, then be found by name with the ownership labels |
| C02 | answer a second launch of the same name with `AlreadyExists`, with one side effect |
| C03 | after a lost launch answer, settle by `inspect`, never by a second launch |
| C04 | list only this fleet's work, read a foreign one as absent, and answer `NotOwned` to anything that would touch it |
| C05 | report 0, 1, 101, 124, 125 and 127 as the command's own codes, and a signal as a signal |
| C06 | deliver 20000 lines as written with their line ends, in order per stream, resume exactly after a number (the same number is the same chunk), and say what a cap cut |
| C07 | answer `Ok` to stop only when the side effect has stopped, and settle once asked again within `stop_grace_ms` |
| C08 | answer `Ok` to stop after the end (asked again if it answered `Ambiguous`) and for a name that is not there, with the outcome kept |
| C09 | end a job at its deadline as timed out, not cancelled |
| C10 | for each capability it declares false, refuse a launch that needs it before creating anything |
| C11 | after the driver is rebuilt on the same state, list the running job and resume its output |
| C12 | bring files back with digests, fail a required pattern that matched nothing, deliver a same-size edit |
| C13 | keep a planted secret out of errors, debug output, records and the stream |
| C14 | show a lost bus as down, not as missing, with its reservation still counted |
| C15 | leave nothing behind after stop and sweep, and keep the named caches |
| K1 to K8 | the chaos cases: the link drops during launch (K1) and during the run (K2), the driver is killed mid-run (K3), the bus goes away (K4), two instances launch one name (K5), a cancel races the end (K6), the executor answers slower than the pass budget (K7), the spool disk fills (K8) |

`docs/depot/driver-parity.csv` says, for each of the 28 workflows of the RY-17 parity file, whether the scheduler, the driver, both or neither owns it, and which of these cases or capabilities covers the driver's share.

## How to add a driver

1. Write `impl Driver for YourDriver` in its own file, behind its own cargo feature, the way `swarm.rs` sits behind `driver-swarm`. Fill `Capabilities` honestly: a flag you set true is a promise a suite case will test, and a flag you leave false is a job the scheduler will route elsewhere or refuse. Pick a short `name`, it is what people read in `depot buses`.
2. Mark every launch with the four `depot.*` labels from `Launch::labels()` and answer `list_owned` from them, so a restart can adopt by name and never touches what is not this fleet's.
3. Make `stop` honest: `Ok` only when the process is gone, an unknown-class error when you asked and cannot prove it.
4. Write a `Fixture` for the suite (see `FakeDriver`'s in `conformance_fake` and the lab one in `conformance_swarm`) and run every id of the table. A case that cannot be staged says why and does not pass.
5. Teach `drivers::build` in `crates/busfactory-depot/src/drivers.rs` to build it. Today it builds the Swarm driver for the whole fleet. Choosing a driver per bus is D2.1.
6. Add the rows it changes to `driver-parity.csv` if it takes over a workflow, and update this page.

The scheduler, the journal and the API stay as they are: the journal is at version 100 and holds no driver column. The driver of a job shows in the audit row of its launch (`job_launch`), its stop (`job_stop`) and a forced settle (`cancel_force`), and a job whose launch has no such row was launched by a build older than D1.5, or was adopted by name after a lost answer (`AlreadyExists` and a retryable answer write no row). Each normal job writes two rows, `job_launch` and one `job_stop` with the answer `ok` (a stop that could not be proven writes one `unproven` row first), all keyed by the passenger id with the passenger, trip and driver in the detail. The audit has no retention, so that is about two rows more per job.

## Conformance backlog

These driver shares have no suite case yet. `driver-parity.csv` marks them `none-yet`, and a case is owed in D1.x for each: W21 gating and parking a bus (`gate_bus`, capability `bus_gate`), W22 the guard service, pressure probes and disk timing, W12 that the job runs in the image it asked for (C01 checks labels and listing only), W09 that the platform is honoured and the job lands on `launch.bus`, W05 `hard_limits` enforced, and the capabilities `hard_limits`, `reports_reservations`, `bus_gate` and `delivery`, which no case reads. C10 exercises only gpus, volumes, secret_files, own_queue, sidecars, nested_engine and quiet_host.
