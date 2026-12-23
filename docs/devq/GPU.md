# GPU workers

A job asks for cards with `--gpus N`, and a worker offers them as a Swarm node generic resource. I haven't done this on a real machine yet, so every step below is the plan to follow and check, not something I've seen run.

## What devq expects

* The node advertises its cards as the generic resource `NVIDIA-GPU`, either as a count (`NVIDIA-GPU=2`) or one named entry per card (`NVIDIA-GPU=GPU-<uuid>`). Named entries let `status` say which card a task was given.
* The pool config can also declare how many cards a node should have: `[nodes.mars] gpus = 1`, keyed by the node's hostname (or id). When it does, devq compares that to what Swarm advertises. If Swarm shows fewer, the node counts as having only what it advertises, and `busfactory --devq workers` prints the difference next to the count, e.g. `0/0 (declared 1, Swarm advertises 0)`. A job that needs a card then ends `unschedulable` with that line in its reason, instead of landing on the node and failing.
* `busfactory --devq workers` gets a GPUS column (reserved/total) when any worker has cards or a problem.

## Setting up a worker

Do this on the worker, as root. It changes the host, so drain the node first (`docker node update --availability drain <node>`), and put it back when the check below passes.

1. Install the NVIDIA driver for the card and reboot. `nvidia-smi -L` has to list the card on the host. With Secure Boot on, the module has to be signed and enrolled (a MOK enrolment at the console).
2. Install the NVIDIA container toolkit from NVIDIA's repository for the distro.
3. Make Docker use it: `nvidia-ctk runtime configure --runtime=docker` (rootless Docker: `--runtime=docker --config=$HOME/.config/docker/daemon.json`).
4. In `/etc/docker/daemon.json` (next to what step 3 wrote) set `"default-runtime": "nvidia"` and the cards:
   `"node-generic-resources": ["NVIDIA-GPU=GPU-<uuid>"]`, one entry per card. The uuids come from `nvidia-smi -L`.
5. In `/etc/nvidia-container-runtime/config.toml` set `swarm-resource = "DOCKER_RESOURCE_NVIDIA-GPU"`, so a task is only given the cards Swarm assigned to it.
6. Restart Docker: `systemctl restart docker`.

## The host edit as a script

Steps 4 to 6 are scripted in `tools/devq-lab/mars-gpu-swarm.sh`, in the same shape as `mars-docker-root.sh`, because MARS has no passwordless sudo:

* `bash tools/devq-lab/mars-gpu-swarm.sh check` prints the cards, `daemon.json` and the `swarm-resource` line, and changes nothing.
* `sudo bash tools/devq-lab/mars-gpu-swarm.sh apply` refuses while pool jobs (containers labelled `devq.managed=true`) run on the host (drain first, or `ALLOW_BUSY=1`), keeps `daemon.json.before-gpu` and `config.toml.before-gpu`, advertises every card `nvidia-smi -L` lists as `NVIDIA-GPU=<uuid>`, sets `swarm-resource`, restarts Docker and runs `nvidia-smi -L` in `GPU_PROBE_IMAGE` (default `192.168.0.10:5000/devq-rust:1`) with `--gpus all`. `GPU_DEFAULT_RUNTIME=0` leaves `default-runtime` out, for trying whether it is needed.
* `sudo bash tools/devq-lab/mars-gpu-swarm.sh rollback` puts both files back from the backups and restarts Docker.

The script is exercised by `crates/busfactory-devq/tests/mars_gpu_swarm_657.rs` against a fake host (fake `docker`, `systemctl` and `nvidia-smi`, copies of both files), so what it writes is checked. What Docker and Swarm do with it on MARS has not been run.

## Checking it

* On the worker: `docker run --rm --gpus all <an image with nvidia-smi> nvidia-smi -L` lists the card.
* On the manager: `docker node inspect <node> --format '{{json .Description.Resources.GenericResources}}'` shows the `NVIDIA-GPU` entries.
* Through devq: set `[nodes.<hostname>] gpus = N` in the pool config, restart the coordinator, then `busfactory --devq workers` should show `0/N` with no problem text, and `busfactory --devq run --gpus 1 -- nvidia-smi -L` should list the card inside the job.

## The GPU job image

`gpu-amd64` is the image for jobs that ask for `--gpus`. `docker/devq-gpu/Dockerfile` builds it on top of the `devq-rust` image you already have (the base is the `BASE` build argument, so nothing new is pulled): it adds the Vulkan loader and `vulkaninfo`, a `nvidia_icd.json` that points the loader at the driver the runtime injects, and `NVIDIA_DRIVER_CAPABILITIES=compute,utility,graphics` so the runtime injects the graphics libraries and not only the compute ones. It is amd64 only, since the card is. It is opt-in: it is not in the shipped pool defaults, because then every setup with an amd64 host would build it. Copy `docker/devq-gpu/pool.toml` into your user or project pool defaults to add it. The image does not set `NVIDIA_VISIBLE_DEVICES`, so a job without `--gpus` sees no card and Swarm's `swarm-resource` setting stays what hands cards out.

Build it natively on an amd64 host, from the repository root: `docker build -f docker/devq-gpu/Dockerfile --build-arg BASE=192.168.0.10:5000/devq-rust:1 -t 192.168.0.10:5000/devq-gpu:1 .` (the base also defaults to that reference, since setup passes none; change both if your devq-rust image has another tag). Then push it to the registry, approve it by digest in the pool config like the others, and hand the same reference to the probe as `--gpu-image`, so the probe and the jobs run one image.

Run it with `busfactory --devq run --gpus 1 --image gpu-amd64 -- sh -c 'nvidia-smi -L && vulkaninfo --summary'`. The adapter list shows the RTX 4060 on the Vulkan backend. planviewer's `issue_2179_atlas_charge` and `render_issue_691_fidelity` are the tests that need that adapter.

### Run on MARS, 2026-12-23

The image was `devq-gpu@sha256:705463c7ba8e1815b6f8ac58312b1e7dcceaa917e8920b33ec3acfbd24dd7c54` (built on `devq-rust:1`), jobs submitted with `--gpus 1 --image gpu-amd64`.

* `nvidia-smi -L` and `vulkaninfo --summary` (job 01a2a166-b0a9-7529-b53c-d204b5655ca8): `GPU 0: NVIDIA GeForce RTX 4060`, Vulkan 1.3.277, `DRIVER_ID_NVIDIA_PROPRIETARY`, `/etc/vulkan/icd.d/nvidia_icd.json` present.
* A wgpu 24 enumeration inside the job (job 01a2a16f-bb7f-74fe-be97-045b4d83b525): `ADAPTER name="NVIDIA GeForce RTX 4060" backend=Vulkan type=DiscreteGpu driver="NVIDIA"`, plus the same card through GL.
* `issue_2179_atlas_charge` with `WGPU_BACKEND=vulkan` (job 01a2a170-d573-7026-a83b-a71366ed966f): 1 passed.
* `render_issue_691_fidelity` (job 01a2a170-eaf1-745f-990e-fef7eb374f0f, `--features shell`): runs on the card but `render_issue_691_the_shell_does_not_drift_further_from_the_main_board_captures` fails, 12.00% of the chrome differs (limit 12.5%) and the top band is at 9.81% against its 8.5%. That is a pixel comparison inside planviewer's test, not the image or the runner, so the image needs no change for it.

What the runs showed about the environment:

* Set `WGPU_BACKEND=vulkan` (`--env WGPU_BACKEND=vulkan`), as planviewer's own gate image does, so the card is picked and not the GL path.
* `error: XDG_RUNTIME_DIR is invalid or not set in the environment.` is printed by the Vulkan loader and is harmless.
* planviewer pins Rust 1.100.0, which `devq-rust:1` does not carry (it has 1.89). The job has network, so `rustup toolchain install 1.100.0 --profile minimal` works, but the job's home is a per-job directory, so the `rustup`/`cargo` proxies fail with "rustup is not installed at '/home/devq/.cargo'". Put the toolchain's own bin directory first instead: `export PATH=$(dirname $(rustup which --toolchain 1.100.0 rustc)):$PATH RUSTUP_TOOLCHAIN=1.100.0`.
* A cold build of planviewer's two test targets took about 20 seconds (render) and 3 minutes (egui app) on 4 cpus.

## Rolling back

Remove the `node-generic-resources`, `default-runtime` and `runtimes` lines you added, restart Docker, and drop `gpus` from the node's config. Jobs that ask for cards go back to `unschedulable`.

## The health probe

Swarm advertises what `daemon.json` says, whether or not the driver still works, so devq asks the card directly. On each GPU worker, run the same `probe` that reports load for the guard service (#591), with an operator token and the two GPU flags:

```
busfactory --devq probe --node <swarm node id> --gpu-image <image with nvidia-smi> --gpu-expect 1
```

On each report (`--interval`, 10 seconds by default) it runs `docker run --rm --pull never --gpus all <image> nvidia-smi -L` in a throw-away container, counts the cards it lists, and sends the answer to the coordinator along with the load, in the same request (`--once` reports a single time). The image has to be on the node already, because the probe never pulls.

A failed query, or fewer cards than expected, marks the node's cards unhealthy. The coordinator then places no GPU job there: the job stays `queued` and `status` says `; mars gpu probe failed: <why>`, CPU jobs are not affected, `busfactory --devq workers` shows the reason in the GPUS column and `doctor` prints it as a warning. The next passing report clears it. A report older than 3 minutes is ignored, so a probe that has died is the same as no probe: the node is trusted again, and one that was never probed is trusted too.

Jobs already running on the node are not touched.

## Proving the probe on MARS

This is the run that has not been done yet, in the order to do it. The coordinator side (what a failed or short report does to placement, the operator-only endpoint, the doctor warning) is covered by tests; what is left needs the card.

1. `busfactory --devq probe --node <id> --gpu-image 192.168.0.10:5000/devq-rust:1 --gpu-expect 1 --once`, then `busfactory --devq workers` shows `0/1` with no problem text.
2. Same with `--gpu-expect 2`: `workers` and `doctor` name the shortage, a `--gpus 1` job stays `queued` with `mars gpu probe failed: ...`, a CPU job still runs.
3. Same with `--gpu-image` set to an image that is not on the node: the query fails, same result.
4. Report with `--gpu-expect 1` again: the queued job goes.
5. Paste the outputs below.

Running the probe from the guard service (today a plain `alpine` `sleep infinity` service) is not done: it needs the engine socket and the `busfactory` binary in that service, and I want to see it on MARS first.

## What is proven

The parsing of the card list, the doctor warning for a failed or short card, the operator-only report over HTTP (a runner token is refused and nothing changes), the placement rules, the endpoint (operator only) and the log line are covered by tests with canned `nvidia-smi -L` output, a fake coordinator clock and the Docker API stand-in. The `docker run --gpus all` call itself, and a real driver failing, have not been seen on a real card.

The job log starts with `devq: GPU <value>` when Swarm hands the container a card (the `DOCKER_RESOURCE_*` variable that step 5 above turns on), so the log and `status` agree on which card it was.
