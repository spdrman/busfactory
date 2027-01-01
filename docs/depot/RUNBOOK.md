# Running a depot fleet (#423)

What the fleet guarantees, and what happens when parts of it break, is in [OPERATIONS.md](OPERATIONS.md).

## How the queue behaves

* A passenger is accepted once it's written to the journal, and stays there across restarts.
* A passenger stays `queued` until the coordinator's own count shows a bus with room for it. Then it hands the passenger to Swarm pinned to that bus (`node.id==<id>`), so Swarm can't start a later passenger in its place. `fleet.max_outstanding_services` (32) still caps the services and `fleet.max_accepted_passengers` (1000) caps the lot. One project, or one principal when a passenger names none, can hold at most `fleet.max_passengers_per_project` (500) unfinished passengers, so one driver cannot fill the queue. A submission over either limit gets HTTP 429 with `Retry-After: 30`, and the message names the setting. `busfactory depot queue` shows the depth, the oldest wait per profile and, bus by bus, why the head of the queue waits; `busfactory doctor --depot` warns when more passengers are queued than the fleet can start within `limits.queue_timeout_seconds` (an estimate from the queued passengers' own sizes and execution timeouts).
* The queue is in priority order (`--priority low|normal|high`, default `normal`), then in submission order. The coordinator scores the buses that have room: the share of the bus still free after the passenger (CPU or memory, whichever is scarcer) minus `fleet.placement_io_weight` (1.0) times its io pressure and `fleet.placement_cpu_weight` (0.5) times its busy cpu share (`cpu_busy_pct`, left out when an older guard sends only the pressure figure), both as fractions and only when the bus has a fresh load report. The highest score wins, so small passengers spread out instead of filling the smallest bus first. `queue` shows each bus's score for the head of the queue.
* A job with no `--platform` is `--platform any` (#805): `run`, `submit`, `depot_submit` and the switchboard all send the portable passenger below, unless the job passes `--platform amd64` or `arm64`, its profile names one, it asks for a GPU, or it names an arch alias such as `rust-arm64`. An image with no partner runs on its own arch, with one line on stderr. A build whose output is arch-specific has to pass `--platform`. `run` prints `running on <bus> (<arch>)`, and `status --json` shows the arch the passenger was placed on in `request.platform`. What an operator notices after the upgrade: arm64 buses start taking jobs that used to wait for amd64, and the warm cache of a key held on one arch still wins the placement.
* `--platform any` with an image pair (the family name plus an alias for each arch, such as `rust` and `rust-arm64`) submits one passenger that carries both images, for `run` and for `submit`. It has one id, one queue position, one log and one outcome. The coordinator picks the arch when it places the passenger, from every bus of either arch that passes the usual rules (room, labels, GPUs, disk, cache key), and records the platform and image it chose on the trip, so `status`, `list` and `buses` show an ordinary passenger from then on. A retry after the fleet ended a trip (a lost bus, an auto retry) may choose again. A command that ends non-zero is final and never moves to the other arch. This replaces the older fan-out into two passengers where the first success won; a client that still sends two separate passengers gets two plain passengers. Without `fleet.arch_share` the placement score decides among all candidate buses. With `fleet.arch_share = { arm64 = 0.25 }` (shares from 0 to 1, adding up to at most 1, an arch left out gets what the others leave) the coordinator counts the `any` passengers it placed in the last 24 hours per arch and prefers the arch furthest under its share. The share is soft: it only breaks ties after a bus that holds the passenger's warm cache key, and a passenger that cannot fit on its preferred arch takes the other. One cache key runs one passenger at a time across both arches, and a passenger is unschedulable only when neither arch could ever hold it. A client from this build against an older coordinator sends the old single-arch request and prints a line saying so, unless the person typed `--platform any` (or the profile says it), and then it stops with an error that says so. A profile can ask for the same with `platform = "any"` (OPERATIONS.md, "Profiles that run on either arch"). Update everything in the order in DEPLOY.md, "Before the first portable passenger", before anybody uses either. `fleet.arch_share` can be reloaded without a restart.
* A later passenger only goes ahead of a waiting one when it can't delay it: it ends (by its execution timeout) before the waiting passenger could start anyway, or it uses room the waiting passenger won't need. So an early big passenger isn't starved by small ones.
* `status` on a queued passenger says where it is, e.g. `number 3 in the queue, waiting for room on a bus; big: cpu (wants 3, free 0)`. A bus that can never take the passenger (a missing label, or a bus kept for other passengers) gets one remark such as `colima lacks big-disk` and no waits, and a bus that could take it says what is short on it. `pending_capacity` should only show for a moment, when Swarm and depot disagree about a bus. `unschedulable` means no bus on the roster could ever hold it. A bus the roster has in counts even while it is out of the fleet (no label, drained), so a passenger that only fits there waits as `queued` with `waits for mars (out: no bus label depot.enabled=true)`. A bus in maintenance counts too (also while it still drains with its label on), and the passenger says `waits for mars (in maintenance)`. In both cases it waits until the bus is back or the queue timeout ends it. A bus the roster has out (`bus check-out`) does not count.
* A passenger can ask for a CPU or one bus without any label being declared: `--cpu-model apple-m2` (or `requires = ["cpu:apple-m2"]`, or `cpu_model` in `depot_submit`) only goes to a bus whose reported CPU model contains that text, ignoring case and spacing, and `--bus mercury` (`bus:mercury`, `bus` in `depot_submit`) only to the bus with that id or hostname. A bus that has not reported its CPU never matches a `cpu:` label. `buses` shows each bus's CPU model and core count. When no eligible bus matches, the passenger is `unschedulable` and the reason names the label. These two do not work in a profile's `requires`, because no bus declares them.
* A bus carries labels from the fleet config (`[buses.<hostname>] labels = ["gpu", "fast-disk"]`, keyed by the bus's hostname or id), and a passenger asks for them with `--require gpu` (repeatable), `requires = ["gpu"]` in a profile, or `requires` in `depot_submit`. It only goes to a bus that has every label, and it's `unschedulable` when no eligible bus does. While it waits, `status` says which bus lacks which label (`; plain lacks gpu`). Labels are lower case names, and a profile that requires one no bus declares fails when the config loads.
* Labels alone don't keep other passengers off a bus: a passenger with no requirement can still land on a labelled bus. To keep a bus for one kind of passenger, list the labels in `exclusive` too (`[buses.colima] labels = ["bench"]`, `exclusive = ["bench"]`). Then only a passenger that requires every exclusive label can go there. Any other passenger goes to another bus, stays `queued` while the others are busy (`; colima takes only passengers that require bench`), and is `unschedulable` when no other bus could ever hold it. An exclusive label has to be one of the bus's `labels`, or the config refuses to load, and `buses` shows `[bench] only bench passengers` for the bus.
* `[queues.<name>]` tables name queues: `buses` (or `labels`, every bus that carries them all), `priority` (0 to 100, default 50), `max_cpu`, `max_memory` (not above `[limits]`), `max_running`, `max_running_per_bus`, `max_unfinished`, `max_unfinished_per_project`, `submitters`, `requires` (labels every bus of the queue carries; two queues cannot claim the same set), `lend_to` (other queues, never itself), `reclaim_grace_seconds` (120) and `settle_seconds` (30). A bus no queue names belongs to `default`, and a bus may be in several queues. With no `[queues]` table the queues are derived: `default` (every bus without an exclusive label) plus one queue per exclusive label, named after it, with `requires` set to that label. `[profiles.<name>] queue = "<queue>"` maps a profile to a queue. Every `[queues]` key reloads live, but a reload that removes a queue with unfinished passengers is refused with their count.
* A passenger asks for graphics cards with `--gpus N` (`gpus` in a profile or in `depot_submit`, 8 at most). The coordinator counts cards per bus next to CPU and memory, so the passenger stays `queued` until a bus has that many free (`status` says `; mars has 0 of 1 GPUs free`), and it ends `unschedulable` when no bus has that many at all. Swarm gets the seat reservation as a generic resource, and `status` shows which card the task was given. How to set a bus up is in [GPU.md](GPU.md).
* Heavy passengers do not pile onto one disk. A profile says `disk_use = "heavy"` (the default) or `"light"`. A bus can carry `disk_slots` heavy passengers (`[buses.mars] disk_slots = 2`), and buses that share one backing disk name the same `disk_group` and share one budget (`[buses.mars] disk_group = "nas"`, `[disk_groups.nas] disk_slots = 2`). A heavy passenger over the budget stays `queued` with `waits for disk on mars (2/2 heavy, disk group nas)`, and `buses` shows the same line. This changes existing configs: with no setting at all, every passenger is heavy, so after a heavy placement on a bus that reports its load, the next heavy passenger waits for a load reading taken at least 10 seconds after that placement, so the io pressure it sees includes the passenger just started. A bus whose io pressure is over `fleet.max_io_pressure` shows `waits for disk (io pressure 52%)`. Light passengers ignore the slots. A bus names either `disk_group` or its own `disk_slots`, not both, a named group needs its `[disk_groups.x]` entry, and slots must be at least 1; the config refuses to load otherwise.
* A passenger whose runner has reported the end of its command stops reading `running`: it shows `collecting` with `the command ended; waiting for its container to stop`. If the container is still there after `limits.report_settle_seconds` (120), the passenger settles with the exit the runner reported, and when the service cannot be removed the reason names the bus and the container to look at (`check bus mars for a leftover container of ...`). Swarm keeps the task record for a moment after a service is deleted, so a removal that is still pending is not a failure: the reason stays untouched and the log only says so at debug level. The note is written once the removal has been pending for the stop grace (120 s), and it is taken off again as soon as the removal goes through, or once Swarm has dropped the service and its task by itself. `status` shows the same rule as `stuck removals now N` (metric `depot_stuck_removals`): a gauge of the removals still pending after that grace, so a removal that goes through drops out of it, and it starts again from zero after a coordinator restart (the sweep retries and the grace runs again).
* A passenger that hasn't started within `limits.queue_timeout_seconds` (4 hours) ends `timed_out`.
* A passenger that has been `starting` on a bus for longer than `limits.start_timeout_seconds` (10 minutes) has its service removed. Once the removal is confirmed and nothing ran, it goes back in the queue as a new trip (at most three trips), and the bus it failed on takes no new passenger for the same time.
* Every approved image is pulled ahead on every ready bus of its architecture, one image at a time per bus, by a one-shot service named `depot-<fleet>-pull-<digest>-<bus>` (label `depot.prepull=true`) that runs `true`. A pull the registry refuses is logged once and left to the first passenger on that bus. `limits.prepull_images = false` turns it off.
* `doctor --depot` run on the manager lists a container that is still running after its service was removed, with the `ssh <bus> docker rm -f <container>` that clears it. A forced cancel also removes that container itself when `[fleet.bus_engines]` gives the bus's engine address (hostname to Docker host, for example `"mars" = "tcp://10.0.0.5:2375"`); without an address, or when the engine refuses, the settled reason names the bus and the doctor line above is what is left to run.
* The depot screen lists passengers newest first. That order is the passenger id order and relies on the ids being UUID v7, which start with their creation time. The `dur` column is how long the passenger ran (start to finish; start to now while it runs; `-` if it never started). Click a heading, or pick it with Left/Right and press `s`: first descending, then ascending, then back to newest first.
* `busfactory depot cancel --force <passenger>` settles one passenger when the manager cannot confirm its stop (`cancelled` if the command never started, `outcome_unknown` if it had) and says which bus may hold a leftover container. `busfactory depot retry <passenger>` works for any finished passenger and for one stuck in `cancel_requested`; `doctor --depot` lists passengers stuck in a transitional state for over ten minutes with the command that clears each.
* A cancel whose stop the manager still hasn't confirmed after `limits.cancel_confirm_seconds` (3 minutes, a minute past the 2 minute grace a fleet without `fleet.bus_engines` waits before it calls a stop confirmed) settles on its own: `cancelled` if the command never started, `outcome_unknown` if it had. The trip is then no longer followed, and the log says so once.
* depot never reruns a passenger by itself, and never runs one on the client.

## Limits

| Setting | Default |
|---|---|
| `limits.max_cpu`, `limits.max_memory` (per passenger) | 16, 64GiB |
| `limits.max_luggage` | 1GiB |
| `limits.max_log_per_passenger` | 32MiB |
| `limits.max_parcels_per_passenger` | 1GiB (and 1000 files) |
| `limits.max_execution_timeout_seconds` | 86400 |
| `limits.max_memory_stall_minutes` | 15 |
| `limits.retention_days` | 7 |
| `cleanup.state_dir_ceiling` (output, parcels and luggage together; results younger than 24 hours stay even above it) | 50GiB |
| `limits.parcel_upload_timeout_seconds` (one upload, start to end) | 900 |
| `limits.report_settle_seconds` (how long a container may outlive its runner's report) | 120 |
| `limits.max_concurrent_staging` (source uploads at once; clients wait up to a minute for a slot, and luggage it already has is not sent again) | 4 |

`cleanup.state_dir_ceiling` is not a hard quota, so watch the state directory's disk. The cleanup removes old output, parcels and luggage, not passenger records.

## Caching

Luggage are stored once per content digest, and buses keep image layers. There's no dependency or build cache: every passenger starts clean and downloads its crates again. If that's too slow, bake the dependencies into your own runner image.

## Security boundary

depot is for code you'd run on a build machine anyway. It isn't a sandbox for hostile source.

* The coordinator holds the manager's Docker socket, which is root on the fleet. Only the coordinator gets it; passengers get no socket, no privileged mode and no host mounts.
* A passenger runs as its image's user with Docker's default capabilities, `no-new-privileges` and hard CPU, memory and PID limits. depot doesn't override the user, so approve only images that set a non-root `USER` (the reference one does).
* All principals share one luggage store, keyed by content digest. An upload is checked against its digest before it's kept, so nobody can put other files under a digest. Somebody who knows another principal's digest can still run a passenger on that source.
* A passenger has whatever network its bus has. Restrict that on the bus if it matters.
* A passenger can read its own token, which opens that trip only.
* Luggage leave out ignored files and things that look like secrets. Patterns miss things, so don't keep secrets in a worktree.
* Client tokens are per principal. Treat the state directory (journal, source luggage, tokens, `runner.key`) as sensitive.

## Doctor checks

Every `busfactory doctor --depot` check has a stable id and prints its fix under the line. This table is generated from the same list the checks read their fix text from, and a test fails when the two differ, so when a check changes, the failing test prints the table to paste between the markers. `doctor --depot --fix <id>` runs only a fix that touches no passenger (today `discovery`, `control-eligible`, `label-drift`, `roster-config-diff` and `config-unapplied`). `control-eligible` writes the control role for the bus and the role stays until `bus role <bus> bus` undoes it, which needs `server.reserve`, and a bus the roster has in is set to out by the fix, so `bus check-in <bus>` follows; `label-drift` runs only for a bus the roster has in, never for one under maintenance or out. When several buses fail the same check, name one with `--fix label-drift=<bus>`; each one it runs is recorded in the audit trail as `doctor_fix` (`busfactory depot audit`). `roster-config-diff` runs `bus check-in` only for a name in `fleet.expected_buses` that the roster does not know and that is a bus of the Swarm, and the coordinator still refuses a control bus; every other difference prints the `expected_buses` edit and `busfactory depot reload`. `config-unapplied` comes from the coordinator: `GET /v1/reload` (operator token) says which keys its config file changes that it does not run yet, and the fix sends `POST /v1/reload`, the same reload SIGHUP does, so the `config_reload` audit entry names the operator; keys that need a restart are only listed, a role the roster holds is never counted (the roster wins at a restart too), and a file the coordinator cannot load shows as a `config-unapplied` warning with the load error. `no-load-report` is never run by doctor: `guard update` needs the docker CLI on the manager and the coordinator's container has none, so the fix names the operator, the manager and the guard service as Swarm spells it (`guard update mars` for `depot-guard-mars`), or says the bus has no guard service yet. Anything that moves data or needs root is printed, never run.

<!-- doctor-checks:begin -->
| Symptom | Check | Fix |
|---|---|---|
| every depot command fails to find the coordinator or its token | `client` | busfactory depot config set client.url <coordinator url>, and client.token_file <path> |
| the coordinator does not answer | `coordinator` | busfactory depot serve on the coordinator's host, or busfactory depot config set client.url <url> if it moved |
| the coordinator moved and clients still use the old address | `discovery` | busfactory doctor --depot --fix discovery, or busfactory depot config set client.url <published url> |
| passengers wait so long they time out in the queue | `queue` | busfactory depot queue, then add a bus or raise limits.queue_timeout_seconds |
| a passenger sits in submitted, starting or collecting | `stuck` | busfactory depot cancel --force <passenger>, then busfactory depot retry <passenger> |
| a container is still running after its passenger was removed | `leftover` | ssh <bus> docker rm -f <container> |
| the registry or guard service is down or failing | `fleet-services` | docker service ps <service> --no-trunc on the manager, then redeploy the registry or guard stack |
| a driver does not answer, or declares less than the passengers need | `driver` | busfactory doctor --depot names what it can and cannot do; fix the manager it talks to, see docs/depot/DRIVER-CONTRACT.md |
| a bus lists fewer cards than it should or a card probe fails | `gpu` | busfactory depot buses, then check nvidia-smi on the bus and the probe's gpu_image |
| a bus left the fleet and nobody removed it | `gone-buses` | busfactory depot bus check-out <name> if the bus left on purpose, else bring it back and relabel it |
| a bus in the expected list is not taking passengers | `expected-buses` | busfactory depot buses for the reason per bus; busfactory depot bus check-out <name> to take one out on purpose |
| a guard runs on a bus that has lost its depot label | `label-drift` | busfactory depot bus check-in <bus> puts the label back (doctor --fix label-drift does this only for a bus the roster has in), busfactory depot yard maintain <bus> keeps the bus out on purpose |
| the coordinator's own bus takes passengers | `control-eligible` | busfactory depot bus role <bus> control keeps passengers off the bus that runs the coordinator, busfactory depot bus role <bus> bus (with server.reserve) lets it take passengers, which is also how to undo doctor --fix control-eligible, except that the fix sets a bus the roster has in to out, so after the bus role run busfactory depot bus check-in <bus> |
| a guard does not report load, so placement is blind | `no-load-report` | the operator runs busfactory depot guard update <bus> on the manager, because it needs the docker CLI there and the coordinator's container has none, then watches busfactory depot buses for the load column; a bus with no depot-guard service gets one first, from the depot-setup join step or with docker service create as docs/depot/INSTALL.md shows |
| io pressure stays high and nobody can say who writes, because the guard has no cgroup mount | `io-attribution` | the operator runs docker service update --detach --mount-add type=bind,src=/sys/fs/cgroup,dst=/host/cgroup,readonly depot-guard-<bus> on the manager (the mount is read-only and the probe only reads io.stat), then busfactory depot buses during the next plateau names the top users |
| a bus is held because its Docker disk is under limits.disk_floor_percent or the byte floor | `disk-floor` | busfactory depot buses names the free space; free space on the bus (docker system prune there, or busfactory depot cache drop <key>), or set limits.disk_floor_bytes and run busfactory depot reload; update the guards one bus at a time so only one bus is checked against the floor at once |
| a disk of a bus has less than a year of writes left at the rate it is used, is past its rated writes, or reports a failing health check | `drive-wear` | busfactory depot buses for the numbers per disk, then plan the replacement before the years run out; a rating in [buses.<name>.drive_tbw] for the disk replaces the table's |
| drive counters are switched on for a bus but nothing is read, because the smartctl image or the bus's engine address is missing | `drive-reader` | set fleet.smartctl_image to an image that has smartctl and pull it on the bus, give the bus an address in fleet.bus_engines (a restart picks that one up), then busfactory depot reload |
| passengers retry again and again, or the retry brake holds them | `automatic-retries` | busfactory depot buses and busfactory depot passengers to see which bus or image is failing passengers; limits.max_auto_retries_per_hour is the brake holding retries back |
| the coordinator restarted and nobody knows why | `restart-unexplained` | busfactory depot audit --since 1h to see what started and stopped the coordinator, restart with busfactory depot restart --reason "<why>", and apply config changes with busfactory depot reload instead of restarting |
| the roster and fleet.expected_buses disagree | `roster-config-diff` | busfactory doctor --depot --fix roster-config-diff=<bus> runs busfactory depot bus check-in <bus> through the coordinator for a Swarm bus the roster does not know yet; for any other difference make [fleet] expected_buses in the coordinator's config match the roster and run busfactory depot reload (doctor never changes a bus the roster has out or in maintenance) |
| the coordinator's config file was edited but not reloaded, so it still runs the old settings | `config-unapplied` | busfactory doctor --depot --fix config-unapplied has the coordinator reload its own file through its API and records it in the audit (busfactory depot reload does the same from any client with an operator token); keys listed as needing a restart take busfactory depot restart --reason "<why>" |
| a bus is not taking passengers | `buses` | busfactory depot buses for the reason per bus |
| the coordinator's bus is not a Swarm manager | `manager` | on the coordinator's host: docker info, and docker swarm init or docker swarm join if this bus is not a manager |
| a profile asks for more than any bus has | `profiles` | edit [profiles.<name>] in the coordinator's config so each fits a bus |
| the client config lists images that differ from the fleet's | `images-drift` | remove [images] from this config, the coordinator's list is used |
| no image is approved | `images` | add [images.<alias>] to the coordinator's config |
| an approved image is missing or does not fit any bus | `image` | docker pull the image into the registry on the manager, or label a bus of the image's arch |
| a profile names an image the fleet does not approve | `profile` | set the profile's image to one the fleet approves, or approve it in the coordinator's config |
| journal writes are slow and every handler lags | `journal-slow` | busfactory depot disk-probe, then busfactory depot state move --to <dir on the best volume> with the coordinator stopped (server.journal_volume pins the answer) |
| passenger output and luggage share the journal's slow volume | `blob-on-journal` | busfactory depot state move --to <dir> --blobs <dir on a big volume>, or set server.blob_dir and restart |
| output, parcels and luggage are over cleanup.state_dir_ceiling and the cleanup can take no more | `state-ceiling` | raise [cleanup] state_dir_ceiling in the coordinator's config when the disk has the room, then busfactory depot reload (a restart gives you 30 minutes in which no result is deleted for the ceiling); otherwise wait for results to pass 24 hours, or send less with each passenger (smaller parcels, a smaller source) |
| reconcile passes keep running past limits.pass_budget_ms | `pass-over-budget` | busfactory depot queue for the slowest phase, then raise limits.pass_budget_ms only if the pass is legitimately long, else look at the journal disk (busfactory doctor --depot, journal-slow) |
| a cancelled passenger stays cancel_requested because the bus never confirms the stop | `stop-unconfirmed` | busfactory depot buses for the bus, ssh <bus> docker rm -f <container> if it still runs, then busfactory depot cancel --force <passenger> |
| Docker's data root sits on a network mount and passengers crawl | `docker-root-network` | set data-root in /etc/docker/daemon.json to a local disk and restart Docker with no passengers running (needs root, so doctor only prints it); busfactory depot yard maintain <bus> first |
| timeouts are shorter than the durations the journal holds | `timeouts` | busfactory depot tune, then set the timeouts it names |
| the last backup or restore drill is overdue | `backup` | busfactory depot backup-status, then busfactory depot backup-drill <dir> |
| a saved cache volume sits on a bus with no cache key behind it | `cache-leftovers` | busfactory depot cache list names it; docker volume rm <volume> on that bus once no passenger mounts it |
| a bus holds more saved cache than cache.max_bytes_per_bus | `cache-over-budget` | busfactory depot cache list, then busfactory depot cache drop <key> for the oldest, or raise [cache] max_bytes_per_bus |
| a cache key has been destroying for a long time because a bus does not answer | `cache-destroy-pending` | busfactory depot cache list shows the key as destroying and its buses; bring the bus back, or busfactory depot cache drop --forget-bus <bus> when it is gone for good |
| a bus's work_volume points at a device, so every cache key on it would share one directory and keyed passengers run there without a saved cache | `cache-shared-volume` | remove work_volume from [buses.<name>] (or its device entry) so each cache key gets its own named volume, then busfactory depot reload |
| keyed passengers are in use but a bus has no fleet.bus_engines or cleanup.docker_hosts entry, so it cannot hold per-key volumes and keyed passengers there run without a saved cache | `cache-no-engine` | set [fleet.bus_engines] <bus> = "unix:///..." or a loopback tcp:// address the coordinator can reach (an ssh-forwarded socket or a TLS socket proxy), then busfactory depot restart --reason "bus engine for <bus>", since a reload keeps fleet.bus_engines as it was |
| exited task containers of finished trips sit on a bus and cleanup.reap is report | `reapable` | run the ssh <bus> docker rm <container> lines the check prints, or set [cleanup] reap = "on" in the coordinator's config and run busfactory depot reload so the coordinator removes them itself |
<!-- doctor-checks:end -->

## Slow passes

A reconcile pass that runs past `limits.pass_budget_ms` is logged as "reconcile pass was slow". Once passes have stayed over the budget for five minutes, `busfactory depot queue` and `doctor` show a warning that says where the latest slow pass spent its time:

- the slowest phase and its milliseconds (`lock`, `health`, `fleet_observation`, `follow`, `dispatch` or one of the housekeeping phases),
- `tick lock`, `health` and `fleet_observation`, each timed on its own (`health` is the Docker `info` call to the manager, `fleet_observation` is the bus, service and task listing),
- the slowest single backend call of that pass by name (for example `docker info` or `list tasks`) and how long it took,
- the host's io pressure (`some avg10` from `/proc/pressure/io`, host-wide even inside the container, so it needs no mount).

The same numbers are in the queue JSON under `slow_pass` (`duration_ms`, `slowest_phase`, `lock_ms`, `health_ms`, `observation_ms`, `slowest_call`, `slowest_call_ms`, `io_pressure_hundredths`) and in the coordinator log line. A big `health` or `fleet_observation` with a small journal time means the time is going into Docker API calls to the Swarm manager; a big `tick lock` means another pass was still running.

## Bus maintenance

A host that comes back under a new swarm id clears its own gone line by itself, also when its old down record is only removed later (the audit log has a `bus_rejoined` entry with the old and new id), so a gone line you still see is a host that has not come back.

```sh
docker node update --availability drain <bus>    # no new passengers; running ones are shut down
busfactory depot yard maintain <bus> --why "disk swap"   # drains: no new passengers, running ones finish, then the label comes off
busfactory depot yard maintain <bus> --why "disk swap" --now   # label off at once; running ones are stopped
busfactory depot bus check-in <bus>                          # back in the fleet
```

`bus role <bus> control|bus --why "..."` sets the bus's role in the roster: a control bus is never in the fleet, and making a bus control takes it out of the roster and drops its label. `bus role <bus> control|bus --for 45m` holds the role for that long and then puts the old one back (see OPERATIONS.md). `yard maintain` keeps the bus in the roster, takes its label off, and records why and who in the roster and the audit. It drains by default: the roster says maintenance and the bus takes no new passengers at once (`buses` shows "draining for maintenance" and how many are still riding), but the label stays on while any passenger rides there, because the label is what keeps a task on its bus and taking it off makes Swarm shut the task down. When the last passenger has settled the coordinator takes the label off and writes `bus_drained` in the audit. A bus with nobody riding goes to maintenance at once. `--now` takes the label off immediately and stops whoever rides there, which is what `yard maintain` did before. A passenger that is queued and not yet placed waits for another bus. Don't remove the label with `docker node update --label-rm` by hand: with `restore_label = true` the coordinator reports that as drift at once (with the command to make it stick) and puts the label back after `fleet.label_drift_grace_seconds` (default 600).

Prefer maintenance and waiting. `yard maintain --now` and `docker node update --availability drain` stop running passengers, and those end `outcome_unknown` or `infrastructure_failed`.

Name the buses the fleet should have in `[fleet] expected_buses = ["HIGARA", "MARS"]`. A listed bus that is missing, down, drained or without the label puts the fleet in a degraded state: the coordinator logs a WARN with the rule the bus fails (and again every half hour while it stays out, then an INFO when it returns), `buses` and the depot screen show the reason next to `ineligible`, the screen header says FLEET DEGRADED, and `doctor --depot` fails. A guard service on a bus that has no label is called out the same way. The roster in the journal is the one list of which buses are in: `expected_buses` only seeds it the first time the coordinator starts, and `doctor --depot` reports when the two differ. Change it with `busfactory depot bus check-in | maintain | remove <name> --why <text>` on the manager; each writes the roster, an audit entry (`busfactory depot audit`) and the label. With `restore_label = true` the coordinator reconciles labels to the roster: a label lost on a bus that is in and ready is put back, and a label found on a bus the roster has out or in maintenance is dropped, in both cases only after `label_drift_grace_seconds` and after logging the drift with the exact command; it never touches a drained, paused or down bus.

## Backup and restore

Everything the coordinator knows is in `server.state_dir`: `journal.sqlite` (and its `-wal` and `-shm` files), `luggage/`, `parcels/`, `runner.key`, and `tokens.json` unless `server.tokens_file` points elsewhere. Back up the config, the certificates and that tokens file too.

Wait until nothing is running, then stop, copy, start:

```sh
# as an operator, until it lists nothing
sudo -u depot DEPOT_CONFIG=/etc/depot/config.toml busfactory depot passengers --state running
sudo systemctl stop depot
sudo tar -C /var/lib/depot -cpf depot-state-$(date +%F).tar state
sudo systemctl start depot
```

Don't copy the SQLite file alone while the coordinator runs. To restore, stop the coordinator, move the current directory aside (`mv state state.superseded`), unpack the copy in its place and start. The directory belongs to its fleet name; another `fleet.name` is refused. Passengers submitted after the backup are gone from the journal, and any service they left behind isn't touched, so look at `docker service ls --filter label=depot.managed=true`.

## Moving the state directory

The journal syncs to disk on every write, so a slow disk under `server.state_dir` slows every handler. `busfactory doctor --depot` times a few hundred small write-and-fsync rounds in the state directory and warns when the p99 is over 50 ms or the host's io pressure (`some avg60` in `/proc/pressure/io`) is over 30%. Run it on the coordinator's host, and again after anything else starts using the same volume.

`busfactory depot disk-probe` answers where it should live. For each volume it runs a throw-away container with only that volume mounted (no network, no Docker socket), times a few hundred write-and-fsync rounds, reads the host's io pressure and lists the containers and iSCSI backing files that use the volume. It prints the volumes ranked and says which one it would use. `--volume PATH` names the candidates (default: the disks mounted where it runs), `--docker "ssh nas docker"` probes another host, `--iscsi-config` points at the target config, and `server.journal_volume` in the config pins the answer.

`server.blob_dir` moves the bulk data off the journal's volume: `luggage/`, `parcels/`, `staging/` and passenger output (one append-only `logs/<trip>.jsonl` per trip, written without an fsync per chunk). It defaults to `server.state_dir`, so nothing moves until it is set; the journal (`journal.sqlite`, `runner.key`, `tokens.json`) stays in `state_dir`, and the journal keeps only the acknowledged sequence number per trip. After a crash the coordinator trims each log file to its last complete line on start and lowers the stored sequence to match, so a runner resends the lost tail from the `stored_seq` it is told. Backups copy the blob files from `blob_dir`, and restoring puts them under the target state directory. Output kept in the journal's `logs` table by an earlier version still reads back. The coordinator also times its own journal write on every pass and logs a warning when it is slow.

`busfactory depot tune` reads the durations the journal already holds and says what each timeout and `server.report_wait_seconds` should be, how many past trips or outages each setting would have cut, and `doctor --depot` warns when a value is too low. If the coordinator is down when a runner finishes, the runner keeps its report in its own subdirectory of `server.spool_dir` (the coordinator makes `<spool_dir>/<trip>` and mounts only that at `/spool`, so a passenger never sees another passenger's token; keep `spool_dir` itself root-only and on the coordinator's host) and `depot-runner hand-in /spool` delivers it later.

With `[server.backup]` set (`to`, `every` 15m, `keep` 96, optional `drill_image`), the coordinator takes an online copy of the journal and its keys on that schedule, prunes the old ones, and once a day restores the newest one in a throw-away place and counts the passengers (in a container with no network and no Docker socket when `drill_image` is set). `busfactory depot backup-status` says what is late, `backup-drill DIR` and `backup-restore DIR STATE_DIR` do it by hand, and `failover --target-host H ...` lists then runs the move to another host from the newest backup (`--dry-run` only prints it). `doctor --depot` fails when the last backup or the last passing drill is overdue.

To move the directory: wait until nothing is running, stop the coordinator and run `busfactory depot state move --to DIR [--blobs DIR]`. It refuses while a trip is running or when the target holds files, copies the journal (a consistent copy, not the live file) and the keys, copies the blob directories to `--blobs` (or to `DIR` when `server.blob_dir` is unset; an explicit `blob_dir` stays put unless `--blobs` is given), checks that the passenger and trip counts and the file counts match, records a `state-move` event in the new journal's audit trail, points `server.state_dir` (and `server.blob_dir`) in the config at the copy, and sets the old directory aside as `state.superseded`. The move takes the state directory's `coordinator.lock`, so it is refused while a coordinator runs. A `blob_dir` inside the state directory moves with it, and one equal to it follows it. A move that fails before the switch clears what it copied, so the same command can be run again. For the bootstrapped coordinator, whose config is `/depot/config.toml` with `state_dir = "/depot/state"` inside the container: `docker stop depot-coordinator`, then run the move in a throw-away container of the same image with the same `-v <scratch>:/depot -e DEPOT_CONFIG=/depot/config.toml` plus the new volume (`-v /volume2/depot:/new`) and `busfactory depot state move --to /new/state`. The config now says `state_dir = "/new/state"`, and a stopped container cannot take a new mount, so re-create it: `docker rm depot-coordinator`, then the same `docker run` as the bootstrap one with `-v /volume2/depot:/new` added. The old directory stays as `/depot/state.superseded` on the old volume. Then start the coordinator and run doctor again to compare the numbers with the old volume. `doctor --depot` raises `blob-on-journal` when the blob directory shares the journal's volume and the journal is slow. A backup taken with `blob_dir` set holds the blob files too, and `backup-restore` puts them back under the target state directory.

## Install and upgrade

Build everything from one commit: the coordinator and client binary (`tools/depot-build.sh`) and the runner image (`docker/depot-rust/Dockerfile`). Note the commit and the image digest.

To upgrade:

1. Wait for running passengers to finish if you can. If you can't, keep the gap under a minute: a runner that loses the coordinator keeps its output, sends it again once the coordinator is back, and holds a finished result for `limits.report_retry_seconds` (30 minutes). What doesn't survive is a passenger that is downloading its source at that moment, submit that one again. `run`, `wait` and `logs --follow` give up after a minute, though the passenger goes on.
2. Back up as above, and keep the old binary (`busfactory.superseded`).
3. Push the new runner image and put its digest in the coordinator's config.
4. Install the new binary and start the service. A journal written by an older release (user_version 1 to 99) is refused, untouched, until it has been converted; later migrations run at start.
5. `busfactory doctor --depot`, then one real passenger.
6. Update the clients' binary.

Rolling back means the old binary **and** the backed up state directory: an older depot refuses a journal a newer one wrote.

Going back, by journal version:

**From 102** (a build with the statistics sampler, back to the one with named queues). Version 102 adds three indexes (`trips_finished`, `trips_started`, `passengers_created`) and two nullable columns on `passengers` (`expected_run_ms`, `submit_group`). It writes no `meta` row, so there is nothing else to clean up. Take the backup first, stop the coordinator, and in a container with sqlite 3.35 or newer run these statements on `journal.sqlite`:

```sql
BEGIN;
DROP INDEX IF EXISTS trips_finished;
DROP INDEX IF EXISTS trips_started;
DROP INDEX IF EXISTS passengers_created;
ALTER TABLE passengers DROP COLUMN expected_run_ms;
ALTER TABLE passengers DROP COLUMN submit_group;
PRAGMA user_version = 101;
COMMIT;
```

The statements run in one transaction, so a run that stops halfway changes nothing and can be started again. To go further back, carry on with the 101 block below. The `fleet.overload_clear_seconds` key is unknown to the older build, so remove it from the config before starting that one.

**From 101** (a build with named queues, back to the one before). Version 101 adds a `queue` column on `passengers` and an index over it. The request JSON never carries the queue, so these are the only things to undo. Take the backup first, stop the coordinator, and in a container with sqlite 3.35 or newer run these statements on `journal.sqlite`:

```sql
DROP INDEX passengers_queue;
ALTER TABLE passengers DROP COLUMN queue;
PRAGMA user_version = 100;
DELETE FROM meta WHERE key = 'queue_backfill';
```

The last statement is what makes a later upgrade resolve the unfinished passengers into their queues again. Remove a `[queues]` table from the config before starting the older build, because it refuses a config with a table it doesn't know.

Upgrading Docker on a bus: remove its label, wait, upgrade, check `doctor`, label it again. Stay on Engine 29.
