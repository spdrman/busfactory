# Running a depot pool (#423)

What the pool guarantees, and what happens when parts of it break, is in [OPERATIONS.md](OPERATIONS.md).

## How the queue behaves

* A job is accepted once it's written to the journal, and stays there across restarts.
* A job stays `queued` until the coordinator's own count shows a worker with room for it. Then it hands the job to Swarm pinned to that worker (`node.id==<id>`), so Swarm can't start a later job in its place. `pool.max_outstanding_services` (32) still caps the services and `pool.max_accepted_jobs` (1000) caps the lot. One project, or one principal when a job names none, can hold at most `pool.max_jobs_per_project` (500) unfinished jobs, so one agent cannot fill the queue. A submission over either limit gets HTTP 429 with `Retry-After: 30`, and the message names the setting. `busfactory depot queue` shows the depth, the oldest wait per profile and, node by node, why the head of the queue waits; `busfactory doctor --depot` warns when more jobs are queued than the pool can start within `limits.queue_timeout_seconds` (an estimate from the queued jobs' own sizes and execution timeouts).
* The queue is in priority order (`--priority low|normal|high`, default `normal`), then in submission order. The coordinator scores the workers that have room: the share of the worker still free after the job (CPU or memory, whichever is scarcer) minus `pool.placement_io_weight` (1.0) times its io pressure and `pool.placement_cpu_weight` (0.5) times its busy cpu share (`cpu_busy_pct`, left out when an older guard sends only the pressure figure), both as fractions and only when the worker has a fresh load report. The highest score wins, so small jobs spread out instead of filling the smallest node first. `queue` shows each worker's score for the head of the queue.
* `--platform any` with an image pair (the family name plus an alias for each arch, such as `rust` and `rust-arm64`) submits one job that carries both images, for `run` and for `submit`. It has one id, one queue position, one log and one outcome. The coordinator picks the arch when it places the job, from every node of either arch that passes the usual rules (room, labels, GPUs, disk, cache key), and records the platform and image it chose on the attempt, so `status`, `list` and `workers` show an ordinary job from then on. A retry after the pool ended an attempt (a lost node, an auto retry) may choose again. A command that ends non-zero is final and never moves to the other arch. This replaces the older fan-out into two jobs where the first success won; a client that still sends two separate jobs gets two plain jobs. Without `pool.arch_share` the placement score decides among all candidate nodes. With `pool.arch_share = { arm64 = 0.25 }` (shares from 0 to 1, adding up to at most 1, an arch left out gets what the others leave) the coordinator counts the `any` jobs it placed in the last 24 hours per arch and prefers the arch furthest under its share. The share is soft: it only breaks ties after a node that holds the job's warm cache key, and a job that cannot fit on its preferred arch takes the other. One cache key runs one job at a time across both arches, and a job is unschedulable only when neither arch could ever hold it. A client from this build against an older coordinator stops with an error that says so. A profile can ask for the same with `platform = "any"` (OPERATIONS.md, "Profiles that run on either arch"). Update everything in the order in DEPLOY.md, "Before the first portable job", before anybody uses either. `pool.arch_share` can be reloaded without a restart.
* A later job only goes ahead of a waiting one when it can't delay it: it ends (by its execution timeout) before the waiting job could start anyway, or it uses room the waiting job won't need. So an early big job isn't starved by small ones.
* `status` on a queued job says where it is, e.g. `number 3 in the queue, waiting for room on a worker`. `pending_capacity` should only show for a moment, when Swarm and depot disagree about a node. `unschedulable` means no node in the pool could ever hold it. A node named in `pool.expected_workers` counts even while it is out (no label, drained), so a job that only fits there waits as `queued` with `waits for mars (out: no node label depot.enabled=true)` until the node is back or the queue timeout ends it.
* A worker carries labels from the pool config (`[nodes.<hostname>] labels = ["gpu", "fast-disk"]`, keyed by the node's hostname or id), and a job asks for them with `--require gpu` (repeatable), `requires = ["gpu"]` in a profile, or `requires` in `depot_submit`. It only goes to a worker that has every label, and it's `unschedulable` when no eligible worker does. While it waits, `status` says which worker lacks which label (`; plain lacks gpu`). Labels are lower case names, and a profile that requires one no node declares fails when the config loads.
* Labels alone don't keep other jobs off a node: a job with no requirement can still land on a labelled worker. To keep a node for one kind of job, list the labels in `exclusive` too (`[nodes.colima] labels = ["bench"]`, `exclusive = ["bench"]`). Then only a job that requires every exclusive label can go there. Any other job goes to another worker, stays `queued` while the others are busy (`; colima takes only jobs that require bench`), and is `unschedulable` when no other worker could ever hold it. An exclusive label has to be one of the node's `labels`, or the config refuses to load, and `workers` shows `[bench] only bench jobs` for the node.
* A job asks for graphics cards with `--gpus N` (`gpus` in a profile or in `depot_submit`, 8 at most). The coordinator counts cards per worker next to CPU and memory, so the job stays `queued` until a worker has that many free (`status` says `; mars has 0 of 1 GPUs free`), and it ends `unschedulable` when no worker has that many at all. Swarm gets the reservation as a generic resource, and `status` shows which card the task was given. How to set a worker up is in [GPU.md](GPU.md).
* Heavy jobs do not pile onto one disk. A profile says `disk_use = "heavy"` (the default) or `"light"`. A node can carry `disk_slots` heavy jobs (`[nodes.mars] disk_slots = 2`), and nodes that share one backing disk name the same `disk_group` and share one budget (`[nodes.mars] disk_group = "nas"`, `[disk_groups.nas] disk_slots = 2`). A heavy job over the budget stays `queued` with `waits for disk on mars (2/2 heavy, disk group nas)`, and `workers` shows the same line. This changes existing configs: with no setting at all, every job is heavy, so after a heavy placement on a node that reports its load, the next heavy job waits for a load reading taken at least 10 seconds after that placement, so the io pressure it sees includes the job just started. A node whose io pressure is over `pool.max_io_pressure` shows `waits for disk (io pressure 52%)`. Light jobs ignore the slots. A node names either `disk_group` or its own `disk_slots`, not both, a named group needs its `[disk_groups.x]` entry, and slots must be at least 1; the config refuses to load otherwise.
* A job whose runner has reported the end of its command stops reading `running`: it shows `collecting` with `the command ended; waiting for its container to stop`. If the container is still there after `limits.report_settle_seconds` (120), the job settles with the exit the runner reported, and when the service cannot be removed the reason names the worker and the container to look at (`check worker mars for a leftover container of ...`). Swarm keeps the task record for a moment after a service is deleted, so a removal that is still pending is not a failure: the reason stays untouched and the log only says so at debug level. The note is written once the removal has been pending for the stop grace (120 s), and it is taken off again as soon as the removal goes through, or once Swarm has dropped the service and its task by itself. `status` shows the same rule as `stuck removals now N` (metric `depot_stuck_removals`): a gauge of the removals still pending after that grace, so a removal that goes through drops out of it, and it starts again from zero after a coordinator restart (the sweep retries and the grace runs again).
* A job that hasn't started within `limits.queue_timeout_seconds` (4 hours) ends `timed_out`.
* A job that has been `starting` on a node for longer than `limits.start_timeout_seconds` (10 minutes) has its service removed. Once the removal is confirmed and nothing ran, it goes back in the queue as a new attempt (at most three attempts), and the node it failed on takes no new job for the same time.
* Every approved image is pulled ahead on every ready node of its architecture, one image at a time per node, by a one-shot service named `depot-<pool>-pull-<digest>-<node>` (label `depot.prepull=true`) that runs `true`. A pull the registry refuses is logged once and left to the first job on that node. `limits.prepull_images = false` turns it off.
* `doctor --depot` run on the manager lists a container that is still running after its service was removed, with the `ssh <node> docker rm -f <container>` that clears it. A forced cancel also removes that container itself when `[pool.node_engines]` gives the node's engine address (hostname to Docker host, for example `"mars" = "tcp://10.0.0.5:2375"`); without an address, or when the engine refuses, the settled reason names the worker and the doctor line above is what is left to run.
* The depot screen lists jobs newest first. That order is the job id order and relies on the ids being UUID v7, which start with their creation time. The `dur` column is how long the job ran (start to finish; start to now while it runs; `-` if it never started). Click a heading, or pick it with Left/Right and press `s`: first descending, then ascending, then back to newest first.
* `busfactory depot cancel --force <job>` settles one job when the manager cannot confirm its stop (`cancelled` if the command never started, `outcome_unknown` if it had) and says which worker may hold a leftover container. `busfactory depot retry <job>` works for any finished job and for one stuck in `cancel_requested`; `doctor --depot` lists jobs stuck in a transitional state for over ten minutes with the command that clears each.
* A cancel whose stop the manager still hasn't confirmed after `limits.cancel_confirm_seconds` (3 minutes, a minute past the 2 minute grace a pool without `pool.node_engines` waits before it calls a stop confirmed) settles on its own: `cancelled` if the command never started, `outcome_unknown` if it had. The attempt is then no longer followed, and the log says so once.
* depot never reruns a job by itself, and never runs one on the client.

## Limits

| Setting | Default |
|---|---|
| `limits.max_cpu`, `limits.max_memory` (per job) | 16, 64GiB |
| `limits.max_snapshot` | 1GiB |
| `limits.max_log_per_job` | 32MiB |
| `limits.max_artifacts_per_job` | 1GiB (and 1000 files) |
| `limits.max_execution_timeout_seconds` | 86400 |
| `limits.max_memory_stall_minutes` | 15 |
| `limits.retention_days` | 7 |
| `limits.artifact_upload_timeout_seconds` (one upload, start to end) | 900 |
| `limits.report_settle_seconds` (how long a container may outlive its runner's report) | 120 |
| `limits.max_concurrent_staging` (source uploads at once; clients wait up to a minute for a slot) | 4 |

There's no pool-wide disk quota, so watch the state directory's disk. Retention removes old output, artifacts and snapshots, not job records.

## Caching

Snapshots are stored once per content digest, and nodes keep image layers. There's no dependency or build cache: every job starts clean and downloads its crates again. If that's too slow, bake the dependencies into your own runner image.

## Security boundary

depot is for code you'd run on a build machine anyway. It isn't a sandbox for hostile source.

* The coordinator holds the manager's Docker socket, which is root on the pool. Only the coordinator gets it; jobs get no socket, no privileged mode and no host mounts.
* A job runs as its image's user with Docker's default capabilities, `no-new-privileges` and hard CPU, memory and PID limits. depot doesn't override the user, so approve only images that set a non-root `USER` (the reference one does).
* All principals share one snapshot store, keyed by content digest. An upload is checked against its digest before it's kept, so nobody can put other files under a digest. Somebody who knows another principal's digest can still run a job on that source.
* A job has whatever network its node has. Restrict that on the node if it matters.
* A job can read its own token, which opens that attempt only.
* Snapshots leave out ignored files and things that look like secrets. Patterns miss things, so don't keep secrets in a worktree.
* Client tokens are per principal. Treat the state directory (journal, source snapshots, tokens, `runner.key`) as sensitive.

## Doctor checks

Every `busfactory doctor --depot` check has a stable id and prints its fix under the line. This table is generated from the same list the checks read their fix text from, and a test fails when the two differ, so when a check changes, the failing test prints the table to paste between the markers. `doctor --depot --fix <id>` runs only a fix that touches no job (today `discovery`, `control-eligible`, `label-drift`, `roster-config-diff` and `config-unapplied`). `control-eligible` writes the control role for the node and the role stays until `node role <node> worker` undoes it, which needs `server.reserve`, and a node the roster has in is set to out by the fix, so `node add <node>` follows; `label-drift` runs only for a node the roster has in, never for one under maintenance or out. When several nodes fail the same check, name one with `--fix label-drift=<node>`; each one it runs is recorded in the audit trail as `doctor_fix` (`busfactory depot audit`). `roster-config-diff` runs `node add` only for a name in `pool.expected_workers` that the roster does not know and that is a node of the Swarm, and the coordinator still refuses a control node; every other difference prints the `expected_workers` edit and `busfactory depot reload`. `config-unapplied` comes from the coordinator: `GET /v1/reload` (operator token) says which keys its config file changes that it does not run yet, and the fix sends `POST /v1/reload`, the same reload SIGHUP does, so the `config_reload` audit entry names the operator; keys that need a restart are only listed, a role the roster holds is never counted (the roster wins at a restart too), and a file the coordinator cannot load shows as a `config-unapplied` warning with the load error. `no-load-report` is never run by doctor: `guard update` needs the docker CLI on the manager and the coordinator's container has none, so the fix names the operator, the manager and the guard service as Swarm spells it (`guard update mars` for `depot-guard-mars`), or says the node has no guard service yet. Anything that moves data or needs root is printed, never run.

<!-- doctor-checks:begin -->
| Symptom | Check | Fix |
|---|---|---|
| every depot command fails to find the coordinator or its token | `client` | busfactory depot config set client.url <coordinator url>, and client.token_file <path> |
| the coordinator does not answer | `coordinator` | busfactory depot serve on the coordinator's host, or busfactory depot config set client.url <url> if it moved |
| the coordinator moved and clients still use the old address | `discovery` | busfactory doctor --depot --fix discovery, or busfactory depot config set client.url <published url> |
| jobs wait so long they time out in the queue | `queue` | busfactory depot queue, then add a node or raise limits.queue_timeout_seconds |
| a job sits in submitted, starting or collecting | `stuck` | busfactory depot cancel --force <job>, then busfactory depot retry <job> |
| a container is still running after its job was removed | `leftover` | ssh <worker> docker rm -f <container> |
| the registry or guard service is down or failing | `pool-services` | docker service ps <service> --no-trunc on the manager, then redeploy the registry or guard stack |
| a node lists fewer cards than it should or a card probe fails | `gpu` | busfactory depot workers, then check nvidia-smi on the node and the probe's gpu_image |
| a node left the pool and nobody removed it | `gone-nodes` | busfactory depot node remove <name> if the node left on purpose, else bring it back and relabel it |
| a node in the expected list is not taking jobs | `expected-workers` | busfactory depot workers for the reason per node; busfactory depot node remove <name> to take one out on purpose |
| a guard runs on a node that has lost its depot label | `label-drift` | busfactory depot node add <node> puts the label back (doctor --fix label-drift does this only for a node the roster has in), busfactory depot node maintain <node> keeps the node out on purpose |
| the coordinator's own node takes jobs | `control-eligible` | busfactory depot node role <node> control keeps jobs off the node that runs the coordinator, busfactory depot node role <node> worker (with server.reserve) lets it take jobs, which is also how to undo doctor --fix control-eligible, except that the fix sets a node the roster has in to out, so after the worker role run busfactory depot node add <node> |
| a guard does not report load, so placement is blind | `no-load-report` | the operator runs busfactory depot guard update <node> on the manager, because it needs the docker CLI there and the coordinator's container has none, then watches busfactory depot workers for the load column; a node with no depot-guard service gets one first, from the depot-setup join step or with docker service create as docs/depot/INSTALL.md shows |
| io pressure stays high and nobody can say who writes, because the guard has no cgroup mount | `io-attribution` | the operator runs docker service update --detach --mount-add type=bind,src=/sys/fs/cgroup,dst=/host/cgroup,readonly depot-guard-<node> on the manager (the mount is read-only and the probe only reads io.stat), then busfactory depot workers during the next plateau names the top users |
| jobs retry again and again, or the retry brake holds them | `automatic-retries` | busfactory depot workers and busfactory depot list to see which node or image is failing jobs; limits.max_auto_retries_per_hour is the brake holding retries back |
| the coordinator restarted and nobody knows why | `restart-unexplained` | busfactory depot audit --since 1h to see what started and stopped the coordinator, restart with busfactory depot restart --reason "<why>", and apply config changes with busfactory depot reload instead of restarting |
| the roster and pool.expected_workers disagree | `roster-config-diff` | busfactory doctor --depot --fix roster-config-diff=<node> runs busfactory depot node add <node> through the coordinator for a Swarm node the roster does not know yet; for any other difference make [pool] expected_workers in the coordinator's config match the roster and run busfactory depot reload (doctor never changes a node the roster has out or in maintenance) |
| the coordinator's config file was edited but not reloaded, so it still runs the old settings | `config-unapplied` | busfactory doctor --depot --fix config-unapplied has the coordinator reload its own file through its API and records it in the audit (busfactory depot reload on the manager does the same by signal); keys listed as needing a restart take busfactory depot restart --reason "<why>" |
| a node is not taking jobs | `nodes` | busfactory depot workers for the reason per node |
| the coordinator's node is not a Swarm manager | `manager` | on the coordinator's host: docker info, and docker swarm init or docker swarm join if this node is not a manager |
| a profile asks for more than any node has | `profiles` | edit [profiles.<name>] in the coordinator's config so each fits a node |
| the client config lists images that differ from the pool's | `images-drift` | remove [images] from this config, the coordinator's list is used |
| no image is approved | `images` | add [images.<alias>] to the coordinator's config |
| an approved image is missing or does not fit any node | `image` | docker pull the image into the registry on the manager, or label a node of the image's arch |
| a profile names an image the pool does not approve | `profile` | set the profile's image to one the pool approves, or approve it in the coordinator's config |
| journal writes are slow and every handler lags | `journal-slow` | busfactory depot disk-probe, then busfactory depot state move --to <dir on the best volume> with the coordinator stopped (server.journal_volume pins the answer) |
| job output and snapshots share the journal's slow volume | `blob-on-journal` | busfactory depot state move --to <dir> --blobs <dir on a big volume>, or set server.blob_dir and restart |
| reconcile passes keep running past limits.pass_budget_ms | `pass-over-budget` | busfactory depot queue for the slowest phase, then raise limits.pass_budget_ms only if the pass is legitimately long, else look at the journal disk (busfactory doctor --depot, journal-slow) |
| a cancelled job stays cancel_requested because the node never confirms the stop | `stop-unconfirmed` | busfactory depot workers for the node, ssh <node> docker rm -f <container> if it still runs, then busfactory depot cancel --force <job> |
| Docker's data root sits on a network mount and jobs crawl | `docker-root-network` | set data-root in /etc/docker/daemon.json to a local disk and restart Docker with no jobs running (needs root, so doctor only prints it); busfactory depot node maintain <node> first |
| timeouts are shorter than the durations the journal holds | `timeouts` | busfactory depot tune, then set the timeouts it names |
| the last backup or restore drill is overdue | `backup` | busfactory depot backup-status, then busfactory depot backup-drill <dir> |
| a saved cache volume sits on a node with no cache key behind it | `cache-leftovers` | busfactory depot cache list names it; docker volume rm <volume> on that node once no job mounts it |
| a node holds more saved cache than cache.max_bytes_per_node | `cache-over-budget` | busfactory depot cache list, then busfactory depot cache drop <key> for the oldest, or raise [cache] max_bytes_per_node |
| a cache key has been destroying for a long time because a node does not answer | `cache-destroy-pending` | busfactory depot cache list shows the key as destroying and its nodes; bring the node back, or busfactory depot cache drop --forget-node <node> when it is gone for good |
| a node's work_volume points at a device, so every cache key on it would share one directory and keyed jobs run there without a saved cache | `cache-shared-volume` | remove work_volume from [nodes.<name>] (or its device entry) so each cache key gets its own named volume, then busfactory depot reload |
| keyed jobs are in use but a node has no pool.node_engines or cleanup.docker_hosts entry, so it cannot hold per-key volumes and keyed jobs there run without a saved cache | `cache-no-engine` | set [pool.node_engines] <node> = "unix:///..." or a loopback tcp:// address the coordinator can reach (an ssh-forwarded socket or a TLS socket proxy), then busfactory depot restart --reason "node engine for <node>", since a reload keeps pool.node_engines as it was |
| exited task containers of finished attempts sit on a node and cleanup.reap is report | `reapable` | run the ssh <node> docker rm <container> lines the check prints, or set [cleanup] reap = "on" in the coordinator's config and run busfactory depot reload so the coordinator removes them itself |
<!-- doctor-checks:end -->

## Slow passes

A reconcile pass that runs past `limits.pass_budget_ms` is logged as "reconcile pass was slow". Once passes have stayed over the budget for five minutes, `busfactory depot queue` and `doctor` show a warning that says where the latest slow pass spent its time:

- the slowest phase and its milliseconds (`lock`, `health`, `snapshot`, `follow`, `dispatch` or one of the housekeeping phases),
- `tick lock`, `health` and `snapshot`, each timed on its own (`health` is the Docker `info` call to the manager, `snapshot` is the node, service and task listing),
- the slowest single backend call of that pass by name (for example `docker info` or `list tasks`) and how long it took,
- the host's io pressure (`some avg10` from `/proc/pressure/io`, host-wide even inside the container, so it needs no mount).

The same numbers are in the queue JSON under `slow_pass` (`duration_ms`, `slowest_phase`, `lock_ms`, `health_ms`, `snapshot_ms`, `slowest_call`, `slowest_call_ms`, `io_pressure_hundredths`) and in the coordinator log line. A big `health` or `snapshot` with a small journal time means the time is going into Docker API calls to the Swarm manager; a big `tick lock` means another pass was still running.

## Node maintenance

A host that comes back under a new swarm id clears its own gone line by itself, also when its old down record is only removed later (the audit log has a `node_rejoined` entry with the old and new id), so a gone line you still see is a host that has not come back.

```sh
docker node update --availability drain <node>    # no new jobs; running ones are shut down
busfactory depot node maintain <node> --why "disk swap"   # no new jobs; running ones finish
busfactory depot node add <node>                          # back in the pool
```

`node role <node> control|worker --why "..."` sets the node's role in the roster: a control node is never in the pool, and making a node control takes it out of the roster and drops its label. `node role <node> control|worker --for 45m` holds the role for that long and then puts the old one back (see OPERATIONS.md). `node maintain` keeps the node in the roster, takes its label off, and records why and who in the roster and the audit. Don't remove the label with `docker node update --label-rm` by hand: with `restore_label = true` the coordinator reports that as drift at once (with the command to make it stick) and puts the label back after `pool.label_drift_grace_seconds` (default 600).

Prefer maintenance and waiting. Draining stops running jobs, and those end `outcome_unknown`.

Name the nodes the pool should have in `[pool] expected_workers = ["HIGARA", "MARS"]`. A listed node that is missing, down, drained or without the label puts the pool in a degraded state: the coordinator logs a WARN with the rule the node fails (and again every half hour while it stays out, then an INFO when it returns), `workers` and the depot screen show the reason next to `ineligible`, the screen header says POOL DEGRADED, and `doctor --depot` fails. A guard service on a node that has no label is called out the same way. The roster in the journal is the one list of which nodes are in: `expected_workers` only seeds it the first time the coordinator starts, and `doctor --depot` reports when the two differ. Change it with `busfactory depot node add | maintain | remove <name> --why <text>` on the manager; each writes the roster, an audit entry (`busfactory depot audit`) and the label. With `restore_label = true` the coordinator reconciles labels to the roster: a label lost on a node that is in and ready is put back, and a label found on a node the roster has out or in maintenance is dropped, in both cases only after `label_drift_grace_seconds` and after logging the drift with the exact command; it never touches a drained, paused or down node.

## Backup and restore

Everything the coordinator knows is in `server.state_dir`: `journal.sqlite` (and its `-wal` and `-shm` files), `snapshots/`, `artifacts/`, `runner.key`, and `tokens.json` unless `server.tokens_file` points elsewhere. Back up the config, the certificates and that tokens file too.

Wait until nothing is running, then stop, copy, start:

```sh
# as an operator, until it lists nothing
sudo -u depot DEPOT_CONFIG=/etc/depot/config.toml busfactory depot list --state running
sudo systemctl stop depot
sudo tar -C /var/lib/depot -cpf depot-state-$(date +%F).tar state
sudo systemctl start depot
```

Don't copy the SQLite file alone while the coordinator runs. To restore, stop the coordinator, move the current directory aside (`mv state state.superseded`), unpack the copy in its place and start. The directory belongs to its pool name; another `pool.name` is refused. Jobs submitted after the backup are gone from the journal, and any service they left behind isn't touched, so look at `docker service ls --filter label=depot.managed=true`.

## Moving the state directory

The journal syncs to disk on every write, so a slow disk under `server.state_dir` slows every handler. `busfactory doctor --depot` times a few hundred small write-and-fsync rounds in the state directory and warns when the p99 is over 50 ms or the host's io pressure (`some avg60` in `/proc/pressure/io`) is over 30%. Run it on the coordinator's host, and again after anything else starts using the same volume.

`busfactory depot disk-probe` answers where it should live. For each volume it runs a throw-away container with only that volume mounted (no network, no Docker socket), times a few hundred write-and-fsync rounds, reads the host's io pressure and lists the containers and iSCSI backing files that use the volume. It prints the volumes ranked and says which one it would use. `--volume PATH` names the candidates (default: the disks mounted where it runs), `--docker "ssh nas docker"` probes another host, `--iscsi-config` points at the target config, and `server.journal_volume` in the config pins the answer.

`server.blob_dir` moves the bulk data off the journal's volume: `snapshots/`, `artifacts/`, `staging/` and job output (one append-only `logs/<attempt>.jsonl` per attempt, written without an fsync per chunk). It defaults to `server.state_dir`, so nothing moves until it is set; the journal (`journal.sqlite`, `runner.key`, `tokens.json`) stays in `state_dir`, and the journal keeps only the acknowledged sequence number per attempt. After a crash the coordinator trims each log file to its last complete line on start and lowers the stored sequence to match, so a runner resends the lost tail from the `stored_seq` it is told. Backups copy the blob files from `blob_dir`, and restoring puts them under the target state directory. Output kept in the journal's `logs` table by an earlier version still reads back. The coordinator also times its own journal write on every pass and logs a warning when it is slow.

`busfactory depot tune` reads the durations the journal already holds and says what each timeout and `server.report_wait_seconds` should be, how many past attempts or outages each setting would have cut, and `doctor --depot` warns when a value is too low. If the coordinator is down when a runner finishes, the runner keeps its report in its own subdirectory of `server.spool_dir` (the coordinator makes `<spool_dir>/<attempt>` and mounts only that at `/spool`, so a job never sees another job's token; keep `spool_dir` itself root-only and on the coordinator's host) and `depot-runner hand-in /spool` delivers it later.

With `[server.backup]` set (`to`, `every` 15m, `keep` 96, optional `drill_image`), the coordinator takes an online copy of the journal and its keys on that schedule, prunes the old ones, and once a day restores the newest one in a throw-away place and counts the jobs (in a container with no network and no Docker socket when `drill_image` is set). `busfactory depot backup-status` says what is late, `backup-drill DIR` and `backup-restore DIR STATE_DIR` do it by hand, and `failover --target-host H ...` lists then runs the move to another host from the newest backup (`--dry-run` only prints it). `doctor --depot` fails when the last backup or the last passing drill is overdue.

To move the directory: wait until nothing is running, stop the coordinator and run `busfactory depot state move --to DIR [--blobs DIR]`. It refuses while an attempt is running or when the target holds files, copies the journal (a consistent copy, not the live file) and the keys, copies the blob directories to `--blobs` (or to `DIR` when `server.blob_dir` is unset; an explicit `blob_dir` stays put unless `--blobs` is given), checks that the job and attempt counts and the file counts match, records a `state-move` event in the new journal's audit trail, points `server.state_dir` (and `server.blob_dir`) in the config at the copy, and sets the old directory aside as `state.superseded`. The move takes the state directory's `coordinator.lock`, so it is refused while a coordinator runs. A `blob_dir` inside the state directory moves with it, and one equal to it follows it. A move that fails before the switch clears what it copied, so the same command can be run again. For the bootstrapped coordinator, whose config is `/depot/config.toml` with `state_dir = "/depot/state"` inside the container: `docker stop depot-coordinator`, then run the move in a throw-away container of the same image with the same `-v <scratch>:/depot -e DEPOT_CONFIG=/depot/config.toml` plus the new volume (`-v /volume2/depot:/new`) and `busfactory depot state move --to /new/state`. The config now says `state_dir = "/new/state"`, and a stopped container cannot take a new mount, so re-create it: `docker rm depot-coordinator`, then the same `docker run` as the bootstrap one with `-v /volume2/depot:/new` added. The old directory stays as `/depot/state.superseded` on the old volume. Then start the coordinator and run doctor again to compare the numbers with the old volume. `doctor --depot` raises `blob-on-journal` when the blob directory shares the journal's volume and the journal is slow. A backup taken with `blob_dir` set holds the blob files too, and `backup-restore` puts them back under the target state directory.

## Install and upgrade

Build everything from one commit: the coordinator and client binary (`tools/depot-build.sh`) and the runner image (`docker/depot-rust/Dockerfile`). Note the commit and the image digest.

To upgrade:

1. Wait for running jobs to finish. A runner that loses the coordinator stops sending output for good.
2. Back up as above, and keep the old binary (`busfactory.superseded`).
3. Push the new runner image and put its digest in the coordinator's config.
4. Install the new binary and start the service. A journal written by an older release (user_version 1 to 99) is refused, untouched, until it has been converted; later migrations run at start.
5. `busfactory doctor --depot`, then one real job.
6. Update the clients' binary.

Rolling back means the old binary **and** the backed up state directory: an older depot refuses a journal a newer one wrote.

Upgrading Docker on a node: remove its label, wait, upgrade, check `doctor`, label it again. Stay on Engine 29.
