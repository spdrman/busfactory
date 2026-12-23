# GPU workers

A job asks for cards with `--gpus N`, and a worker offers them as a Swarm node generic resource. I have now run this on MARS (one RTX 4060, driver 550.163.01), and the section "What ran on MARS" below has the job ids. The health probe has since been run against the card too (see "What is proven" at the end).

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

The script is exercised by `crates/busfactory-devq/tests/mars_gpu_swarm_657.rs` against a fake host (fake `docker`, `systemctl` and `nvidia-smi`, copies of both files), so what it writes is checked. On MARS the same edits were made by hand with the node paused (not drained), so the script itself has not been run there, only its tests. What Docker and Swarm did with those edits is under "What ran on MARS".

## Checking it

* On the worker: `docker run --rm --gpus all <an image with nvidia-smi> nvidia-smi -L` lists the card.
* On the manager: `docker node inspect <node> --format '{{json .Description.Resources.GenericResources}}'` shows the `NVIDIA-GPU` entries.
* Through devq: set `[nodes.<hostname>] gpus = N` in the pool config, restart the coordinator, then `busfactory --devq workers` should show `0/N` with no problem text, and `busfactory --devq run --gpus 1 -- nvidia-smi -L` should list the card inside the job.

## The GPU job image

`gpu-amd64` is the image for jobs that ask for `--gpus`. `docker/devq-gpu/Dockerfile` builds it on top of the `devq-rust` image you already have (the base is the `BASE` build argument, so nothing new is pulled): it adds the Vulkan loader and `vulkaninfo`, a `nvidia_icd.json` that points the loader at the driver the runtime injects, and `NVIDIA_DRIVER_CAPABILITIES=compute,utility,graphics` so the runtime injects the graphics libraries and not only the compute ones. It is amd64 only, since the card is. It is opt-in: it is not in the shipped pool defaults, because then every setup with an amd64 host would build it. Copy `docker/devq-gpu/pool.toml` into your user or project pool defaults to add it. The image does not set `NVIDIA_VISIBLE_DEVICES`, so a job without `--gpus` sees no card and Swarm's `swarm-resource` setting stays what hands cards out.

Build it natively on an amd64 host, from the repository root: `docker build -f docker/devq-gpu/Dockerfile --build-arg BASE=192.168.0.10:5000/devq-rust:1 -t 192.168.0.10:5000/devq-gpu:1 .` (the base also defaults to that reference, since setup passes none; change both if your devq-rust image has another tag). Then push it to the registry, approve it by digest in the pool config like the others, and hand the same reference to the probe as `--gpu-image`, so the probe and the jobs run one image.

Run it with `busfactory --devq run --gpus 1 --image gpu-amd64 -- sh -c 'nvidia-smi -L && vulkaninfo --summary'`. The adapter list should show the RTX 4060 on the Vulkan backend. planviewer's `issue_2179_atlas_charge` and `render_issue_691_fidelity` are the tests that need that adapter. On MARS the image is built, pushed and pinned as `gpu-amd64`, and `vulkaninfo --summary` through the pool lists the card as a discrete NVIDIA GPU (job `01a2a16f-7f52-7168-ba35-b50b61613bc3`). An earlier build of the image failed with `Could not get 'vkCreateInstance' via 'vk_icdGetInstanceProcAddr' for ICD libGLX_nvidia.so.0`, so the ICD file matters. The two planviewer tests have not been run through it.

## What ran on MARS

Swarm shows `NVIDIA-GPU` on MARS and `busfactory --devq workers` prints `gpus 0/1  [gpu,wgpu]` with no problem text. The resource name is `NVIDIA-GPU` and the value is the card's `GPU-<uuid>`, as above. `daemon.json` there has `"default-runtime": "nvidia"` as well; I did not try it without, so I can't say it is needed (`GPU_DEFAULT_RUNTIME=0` is the way to try).

Through the pool, with `--gpus 1 --image gpu-amd64`:

* `nvidia-smi -L` lists `GPU 0: NVIDIA GeForce RTX 4060 (UUID: GPU-80c831e6-d88b-c06e-4ca3-bbc28775618f)` (job `01a2a166-4d71-7576-8190-ef3406d71209`).
* Two such jobs serialise: the second (`01a2a166-518c-73d7-929e-ee091b915281`) sat `queued` with `MARS has 0 of 1 GPUs free` while the first ran, and started about 27 seconds after it ended.
* The container has `DOCKER_RESOURCE_NVIDIA-GPU=GPU-80c8...` and `NVIDIA_VISIBLE_DEVICES=void` (job `01a2a167-c0b6-75ff-9e6d-7dde59098d5f`), and so does the runner process (the parent of the command).
* Without `--gpus`, the same image sees no card (job `01a2a167-9877-700d-a360-d722843606bc`): `NVIDIA_VISIBLE_DEVICES` is empty, there is no `/dev/nvidia*`, and `nvidia-smi` is not found.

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

The order to follow:

1. `busfactory --devq probe --node <id> --gpu-image <the gpu-amd64 reference> --gpu-expect 1 --once`, then `busfactory --devq workers` shows `0/1` with no problem text.
2. Same with `--gpu-expect 2`: `workers` and `doctor` name the shortage, a `--gpus 1` job stays `queued` with `mars gpu probe failed: ...`, a CPU job still runs.
3. Same with `--gpu-image` set to an image that is not on the node: the query fails, same result.
4. Report with `--gpu-expect 1` again: the problem text goes and the job is no longer held for it.

To run it from the guard so it reports on its own, `busfactory --devq guard update <node> --gpu-image <reference> --gpu-expect 1` (see INSTALL.md). The probe asks Docker through its API (no docker CLI in the guard image), so the guard needs root and `/var/run/docker.sock`. A card query that is slow no longer holds the load report back: the loop reports load every interval and sends the card answer on its own when it arrives. A query gets 120 seconds, and the container it made is removed even when it timed out.

## What is proven

On 2026-12-23, on the real pool (coordinator on HIGARA, card on MARS, an RTX 4060), with the guard image built from this branch (`192.168.0.10:5000/devq-guard@sha256:68486ba9...`) run as one-shot services on MARS with `--once` (the pool's guards are still the plain `alpine` ones, see below). Times are UTC.

* 07:55 `--gpu-expect 1` with the gpu-amd64 image: `workers` shows `gpus 0/1`, no problem text, with the measured line next to it (`measured cpu 0% io 32% mem 6% load 11.01`).
* 07:57 `--gpu-expect 2`: `gpus 0/1 (the card query listed 1 of 2 cards)`. A `--gpus 1 --image gpu-amd64` job (01a2a1e8-617a-73b1-8b8e-69cb1a9aa8ee) stayed `queued` with `number 7 in the queue, waiting for room on a worker; MARS gpu probe failed: the card query listed 1 of 2 cards`, while a CPU job submitted at the same time (01a2a1e8-63df-7028-9d24-e87b9eeb7a89) ran.
* 08:06 a wrong image (`192.168.0.10:5000/devq-gpu-missing:0`): `gpus 0/1 (the card query failed: Docker responded with status code 404: No such image: ...)`, and the next `--gpus 1` job (01a2a1f0-61a9-7444-9a69-780d51d3e240) stayed `queued` with that reason.
* 08:15 `--gpu-expect 1` with the right image again: `gpus 0/1` with no text, and the queued job's reason lost the `gpu probe failed` part.
* A `--gpus 1` job that did run reported `GPU 0: NVIDIA GeForce RTX 4060 (UUID: GPU-80c831e6-d88b-c06e-4ca3-bbc28775618f)`.

What I also saw, and have not fixed: on a busy MARS (memory 99% reserved, io pressure 60 to 70%) the throw-away GPU container sometimes takes more than a minute to start. One report timed out with `Timeout error` and one with `no answer in 120s`, so a card that is fine can read as failed for as long as the next report takes. Containers from timed-out queries were left `Created` on MARS.

The guards on HIGARA and MARS were not moved: the pool's tokens file has no `load_only` token and the swarm has no `devq-guard-token` secret or `devq-guard-config` and `devq-ca` configs, which `guard update` needs. Adding a token to the coordinator's tokens file is a change to the live coordinator that I was not cleared to make.

Covered by tests with canned `nvidia-smi -L` output, a fake coordinator clock and the Docker API stand-in: the parsing of the card list, the doctor warning for a failed or short card, the placement rules, the operator-only report over HTTP (a runner token and a non-operator client token are refused and nothing changes, red with the check removed and green with it back), a card query that never answers not holding the load report back, and the log line.

The job log starts with `devq: GPU <value>` when the runner sees a `DOCKER_RESOURCE_*` variable (the one Swarm sets and step 5 above turns on). On MARS, with the runner in the rebuilt `gpu-amd64` image, the first line of the log is `devq: GPU GPU-80c831e6-d88b-c06e-4ca3-bbc28775618f`, followed by the `nvidia-smi -L` output (job `01a2a184-22db-7084-8224-e8c26cb96b8b`). An image whose runner is older than that line (the first `devq-rust:1` build) does not print it. `status` says `running with GPU <value>` too, but I have not seen that on MARS yet: it needs the coordinator to run this change. Docker 29.6.2 returns a task's cards under `GenericResources` where the API description says `AssignedGenericResources`, so the coordinator reads both.
