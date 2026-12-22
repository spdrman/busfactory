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

## Checking it

* On the worker: `docker run --rm --gpus all <an image with nvidia-smi> nvidia-smi -L` lists the card.
* On the manager: `docker node inspect <node> --format '{{json .Description.Resources.GenericResources}}'` shows the `NVIDIA-GPU` entries.
* Through devq: set `[nodes.<hostname>] gpus = N` in the pool config, restart the coordinator, then `busfactory --devq workers` should show `0/N` with no problem text, and `busfactory --devq run --gpus 1 -- nvidia-smi -L` should list the card inside the job.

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

## The GPU image

`devq-rust` has `nvidia-smi` when the runtime injects it, but nothing in it asks for the graphics side of the driver, and it has no Vulkan loader. `docker/devq-gpu/Dockerfile` adds that on top of the `devq-rust` image already on the hosts (`BASE` has no default, so nothing new is pulled): `libvulkan1`, `mesa-vulkan-drivers` (lavapipe, the software adapter, as a fallback) and `vulkan-tools`, plus `NVIDIA_DRIVER_CAPABILITIES=compute,utility,graphics` so the toolkit mounts the Nvidia Vulkan driver next to the card. It still runs as uid 10001 with the runner as its command.

Build it in a throw-away container on a host (from the repo root, naming the base by the reference you already approved) and push it to the registry like `devq-rust`:

```
docker build -f docker/devq-gpu/Dockerfile --build-arg BASE=<registry>/devq-rust:1 -t <registry>/devq-gpu:1 .
```

Pin the digest in the pool config, with a profile that asks for a card:

```toml
[images.gpu]
reference = "<registry>/devq-gpu@sha256:<digest>"

[profiles.gpu]
cpu = "2"
memory = "3GiB"
execution_timeout_seconds = 3600
image = "gpu"
gpus = 1
```

`busfactory --devq run --profile gpu -- list-adapters.sh --card` prints `nvidia-smi -L` and `vulkaninfo --summary`, and fails unless a Vulkan adapter named NVIDIA is there (without `--card` it only prints, so a job on a node with no card still shows lavapipe). A wgpu adapter comes from the same Vulkan loader and drivers, so a card in that list is the one wgpu picks.

The probe uses the same image, which has `nvidia-smi`: `--gpu-image <registry>/devq-gpu@sha256:<digest>`. It must be on the node already.

## What is proven

The parsing of the card list, the placement rules, the endpoint (operator only) and the log line are covered by tests with canned `nvidia-smi -L` output, a fake coordinator clock and the Docker API stand-in. The `docker run --gpus all` call itself, and a real driver failing, have not been seen on a real card. The doctor warning for a failed or short card is covered by its own test, and so is the operator-only endpoint (the test fails when the endpoint ignores the card report). The GPU image files are checked by tests for what they contain; I haven't built the image or run it on a card yet.

The job log starts with `devq: GPU <value>` when Swarm hands the container a card (the `DOCKER_RESOURCE_*` variable that step 5 above turns on), so the log and `status` agree on which card it was.
