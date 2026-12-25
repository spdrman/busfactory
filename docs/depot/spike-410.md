# #410 spike: Swarm batch passengers and resource seat reservations

The lab starts privileged containers, so it only runs where the host owner has agreed to that. Verdict: **GO**,
see [ADR-I-001](ADR-I-001-swarm.md).

## The lab

`tools/depot-lab/up.sh` starts, on whichever daemon `DEPOT_LAB_DOCKER` points at:

* a user-defined network and a `registry:2`, so passengers name their image by digest;
* two privileged `docker:dind` buses, a manager pinned to 2 CPUs and a bus pinned to 4, with 2 GiB and
  3.5 GiB of real memory. Each bus's `/var/lib/docker` is a tmpfs volume, kept mounted across bus restarts
  by a tiny holder container. `swarm init` and `join` happen inside the nested daemons only.

No published ports, no host mounts, everything is `--rm` and named `bf-lab-<id>-*`, and each container stops
itself after 90 minutes even if the script that started it dies. `down.sh` removes it all by name.

dind does not virtualise memory (both buses advertise the outer host's), so the memory capacities are made
different with a seat reservation-only guard service on each bus, which is the headroom approach from the spec.

```
tools/depot-lab/build-probe.sh                      # not privileged, run it first
DEPOT_LAB_PRIVILEGED_OK=1 tools/depot-lab/spike.sh   # everything
DEPOT_LAB_PRIVILEGED_OK=1 DEPOT_LAB_DIND_IMAGE=docker:26.1.4-dind tools/depot-lab/spike.sh # older engine
tools/depot-lab/down.sh --images
```

`DEPOT_LAB_DOCKER` is the docker command to use (a wrapper that targets a remote host works). Other settings
(lab id, subnet, CPU sets, images) are at the top of `lib.sh`. Transcripts land in `docs/depot/data/`.

## Experiments and acceptance boxes

| #410 box | Experiment |
|---|---|
| two buses with distinct capacities, saturate one, place on the other | `e00_versions_and_capacity`, `e20_saturation_then_release` |
| pending passenger runs when capacity frees up | `e20_saturation_then_release` |
| larger than any bus never runs; permanent mismatch vs temporary | `e30_never_fits`, `e55` (missing image) |
| CPU and memory enforcement, exit, OOM, logs, removal | `e40`, `e50`, `e60`, `e70_cancel`, `e80_manager_restart`, `e85_bus_loss` |
| ADR, reproducible scripts, go/no-go | [ADR-I-001](ADR-I-001-swarm.md) |
| bus headroom guard (scope) | `e10_headroom_guard` |
| bollard on Rust 1.89 (scope) | `build-probe.sh`, `e45_bollard` |

`CHECK ... INCONC` means a precondition never happened, so the run says nothing either way.
`CHECK ... PASS/FAIL` lines are things depot depends on. `CHECK ... SEEN` lines are behaviour I want written
down whichever way it goes, for example:

* whether a removed service's seat reservation is handed out while its container is still in the stop grace period;
* whether updating a finished passenger service runs it again;
* what the manager says for "full right now" and for "never fits";
* whether Swarm lets a passenger swap past its memory limit;
* whether an OOM kill can be told apart from the manager alone.

## Repository notes (scope item)

Rust 1.89 pinned, `members = ["crates/*"]`, so depot crates join the workspace by existing. SQLite, hyper,
reqwest, rustls and rmcp are already in the lockfile. `bollard` and `tar` are new. The probe has its own
workspace and lockfile under `tools/depot-lab/bollard-probe`, so it changes nothing in the root `Cargo.lock`.

Runner packaging: the plan is a small Linux binary baked into approved toolchain images, built per platform
(x86_64 first). The lab does not build it, that is #416.

## Results

`bollard` 0.22.0 (`bollard-stubs` 1.57.0-rc.29.10.0, default features) builds and passes clippy with rustc
1.89.0 on linux/amd64.

### Run 1: 2026-12-08 01:12 to 01:55 UTC, MARS (outer Engine 26.1.5), buses on 29.10.1

[Transcript](data/410-spike-docker-29.10.1-dind-20261208T011220Z.log). These are observations from one loaded
host, not measurements.

Usable: everything in `e00` to `e50`, the log and removal checks in `e60`, and the pending-cancel and
update-reruns checks in `e70`. The findings are in [ADR-I-001](ADR-I-001-swarm.md).

**Not usable**, whatever the transcript's CHECK lines say:

* the log flood in `e60` and `--replicas 0` in `e70`: the passengers never got past `preparing`;
* "removed container still running after 60 s": the passenger was still `starting` when I removed it, and every
  command was taking tens of seconds. One thing in it is worth confirming: the next passenger stayed pending while
  the removed container was still up;
* "manager did not come back": the outer daemon could not restart the bus at all ("tried to kill container,
  but did not receive an exit event"), which left it dead;
* everything after that (bus loss, missing image, network, secrets, bollard) talked to a dead manager.

The host was starved. A few minutes after the run, a 64 MiB container that only read `/proc` took 17 minutes
from `docker run` to exit. Right after the run it had a load of 26 to 33 on 28 CPUs, I/O pressure `some` around
55 to 60% with `full` at 32% over five minutes, CPU `some` over 70%, and plenty of free memory. I did not
take a reading during the run, so tying the stalls to disk I/O is an inference.

The script's own part in it: it carried on after a wait timed out, so unmet preconditions turned into PASS,
FAIL and SEEN lines, and leftovers from one experiment blocked the next. Now a missed precondition is
`INCONC`, an unhealthy lab stops the run, every experiment starts with a load and pressure fleet observation, waits are
240 s, the run refuses to start on a host that needs more than 20 s for an empty container, and each bus's `/var/lib/docker` is a tmpfs volume (not a host path) so disk stalls stay out of raft.

### Runs 2 and 3: 2026-12-08 03:17 and 03:46 UTC, same host and versions

[Run 2](data/410-spike-docker-29.10.1-dind-20261208T031741Z.log) is `e40 e45 e55 e60 e70`, [run 3](data/410-spike-docker-29.10.1-dind-20261208T034628Z.log) is `e80 e85` (`e00` and `e10` ran in both). Every
check passed, with no `INCONC`. The host was still busy (load 5 to 29, I/O `full` up to 80% over ten
seconds), the buses' own memory never went past a quarter of their limit. `e20`, `e30` and `e50` were not
rerun: their results come from run 1, from before it fell apart.

Beyond the checks:

* `--memory-swap 0` gave a passenger no swap;
* bollard: create, 409 on a second create with the same name, exit 4 and logs read back, 404 after delete;
* a missing image ends `rejected` with `failed to resolve reference ... not found`;
* a passenger with no `--network` reached an address outside its bus, and read its secret from `/run/secrets`;
* log rotation at 2 x 64 KiB kept lines 19045 to 19999 of 20000;
* a removed passenger that ignored SIGTERM got SIGKILL 30 s later and died 38 s after the first signal. Its task
  record lasted as long as the container, and the next passenger started about 2 s after it died;
* manager restart and a 60 s manager outage: same task ids, right outcomes, nothing ran twice;
* bus paused: bus down, task still `running`, no replacement, still one task when it came back;
* bus restart: one task, `failed`, exit code 0, `No such container`, no replacement.

## Not covered by a dind lab

* Real multi-host networking (ports 2377, 7946, 4789), real memory per bus, real bus loss.
* Shared-host behaviour where something outside Swarm eats the CPU or memory.
* ARM64.
