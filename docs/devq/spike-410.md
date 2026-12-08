# #410 spike: Swarm batch jobs and resource reservations

The lab scripts are written and **have not been run**. They start privileged containers, and I need the host
owner's OK for that first. Everything here describes what they are meant to show.

## The lab

`tools/devq-lab/up.sh` starts, on whichever daemon `DEVQ_LAB_DOCKER` points at:

* a user-defined network and a `registry:2`, so jobs name their image by digest;
* two privileged `docker:dind` nodes, a manager pinned to 2 CPUs and a worker pinned to 4, with 2 GiB and
  3.5 GiB of real memory. `swarm init` and `join` happen inside the nested daemons only.

No published ports, no host mounts, everything is `--rm` and named `bf-lab-<id>-*`, and each container stops
itself after an hour even if the script that started it dies. `down.sh` removes it all by name.

dind does not virtualise memory (both nodes advertise the outer host's), so the memory capacities are made
different with a reservation-only guard service on each node, which is the headroom approach from the spec.

```
tools/devq-lab/build-probe.sh                      # not privileged, run it first
DEVQ_LAB_PRIVILEGED_OK=1 tools/devq-lab/spike.sh   # everything
DEVQ_LAB_PRIVILEGED_OK=1 DEVQ_LAB_DIND_IMAGE=docker:26.1.4-dind tools/devq-lab/spike.sh # older engine
tools/devq-lab/down.sh --images
```

`DEVQ_LAB_DOCKER` is the docker command to use (a wrapper that targets a remote host works). Other settings
(lab id, subnet, CPU sets, images) are at the top of `lib.sh`. Transcripts land in `docs/devq/data/`.

## Experiments and acceptance boxes

| #410 box | Experiment |
|---|---|
| two workers with distinct capacities, saturate one, place on the other | `e00_versions_and_capacity`, `e20_saturation_then_release` |
| pending job runs when capacity frees up | `e20_saturation_then_release` |
| larger than any worker never runs; permanent mismatch vs temporary | `e30_never_fits`, `e90` (missing image) |
| CPU and memory enforcement, exit, OOM, logs, removal | `e40`, `e50`, `e60`, `e70_cancel`, `e80_manager_restart`, `e85_worker_loss` |
| ADR, reproducible scripts, go/no-go | [ADR-I-001](ADR-I-001-swarm.md) |
| node headroom guard (scope) | `e10_headroom_guard` |
| bollard on Rust 1.89 (scope) | `build-probe.sh`, `e95_bollard` |

`CHECK ... PASS/FAIL` lines are things devq depends on. `CHECK ... SEEN` lines are behaviour I want written
down whichever way it goes, for example:

* whether a removed service's reservation is handed out while its container is still in the stop grace period;
* whether updating a finished job service runs it again;
* what the manager says for "full right now" and for "never fits";
* whether Swarm lets a job swap past its memory limit;
* whether an OOM kill can be told apart from the manager alone.

## Repository notes (scope item)

Rust 1.89 pinned, `members = ["crates/*"]`, so devq crates join the workspace by existing. SQLite, hyper,
reqwest, rustls and rmcp are already in the lockfile. `bollard` and `tar` are new. The probe has its own
workspace and lockfile under `tools/devq-lab/bollard-probe`, so it changes nothing in the root `Cargo.lock`.

Runner packaging: the plan is a small Linux binary baked into approved toolchain images, built per platform
(x86_64 first). The lab does not build it, that is #416.

## Results

No lab run yet, so no Swarm behaviour is recorded.

The one thing that needs no lab: `bollard` 0.22.0 (`bollard-stubs` 1.57.0-rc.29.10.0, default features) builds
and passes clippy with rustc 1.89.0 on linux/amd64, using the probe's committed lockfile. Whether it drives a
replicated job is still open.

## Not covered by a dind lab

* Real multi-host networking (ports 2377, 7946, 4789), real memory per node, real node loss.
* Shared-host behaviour where something outside Swarm eats the CPU or memory.
* ARM64.
