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

## What devq does not check yet

Swarm advertises what the config file says, whether or not the driver still works. If a kernel update breaks the driver, the card still shows as advertised and a GPU job fails when its container starts (the task is rejected and the job ends `infrastructure_failed`). Until a probe exists, run the `nvidia-smi -L` check after every kernel or driver update, and drain the node if it fails.
