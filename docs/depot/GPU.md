# GPU buses

A passenger asks for cards with `--gpus N`, and a bus offers them as a Swarm bus generic resource. I have now run this on MARS (one RTX 4060, driver 550.163.01), and the section "What ran on MARS" below has the passenger ids. The health probe has since been run against the card too (see "What is proven" at the end).

## What depot expects

* The bus advertises its cards as the generic resource `NVIDIA-GPU`, either as a count (`NVIDIA-GPU=2`) or one named entry per card (`NVIDIA-GPU=GPU-<uuid>`). Named entries let `status` say which card a task was given.
* The fleet config can also declare how many cards a bus should have: `[buses.mars] gpus = 1`, keyed by the bus's hostname (or id). When it does, depot compares that to what Swarm advertises. If Swarm shows fewer, the bus counts as having only what it advertises, and `busfactory depot buses` prints the difference next to the count, e.g. `0/0 (declared 1, Swarm advertises 0)`. A passenger that needs a card then ends `unschedulable` with that line in its reason, instead of landing on the bus and failing.
* `busfactory depot buses` gets a GPUS column (reserved/total) when any bus has cards or a problem.

## Setting up a bus

Do this on the bus, as root. It changes the host, so drain the bus first (`docker node update --availability drain <bus>`), and put it back when the check below passes.

1. Install the NVIDIA driver for the card and reboot. `nvidia-smi -L` has to list the card on the host. With Secure Boot on, the module has to be signed and enrolled (a MOK enrolment at the console).
2. Install the NVIDIA container toolkit from NVIDIA's repository for the distro.
3. Make Docker use it: `nvidia-ctk runtime configure --runtime=docker` (rootless Docker: `--runtime=docker --config=$HOME/.config/docker/daemon.json`).
4. In `/etc/docker/daemon.json` (next to what step 3 wrote) set `"default-runtime": "nvidia"` and the cards:
   `"bus-generic-resources": ["NVIDIA-GPU=GPU-<uuid>"]`, one entry per card. The uuids come from `nvidia-smi -L`.
5. In `/etc/nvidia-container-runtime/config.toml` set `swarm-resource = "DOCKER_RESOURCE_NVIDIA-GPU"`, so a task is only given the cards Swarm assigned to it.
6. Restart Docker: `systemctl restart docker`.

## The host edit as a script

Steps 4 to 6 are scripted in `tools/depot-lab/mars-gpu-swarm.sh`, in the same shape as `mars-docker-root.sh`, because MARS has no passwordless sudo:

* `bash tools/depot-lab/mars-gpu-swarm.sh check` prints the cards, `daemon.json` and the `swarm-resource` line, and changes nothing.
* `sudo bash tools/depot-lab/mars-gpu-swarm.sh apply` refuses while fleet passengers (containers labelled `depot.managed=true`) run on the host (drain first, or `ALLOW_BUSY=1`), keeps `daemon.json.before-gpu` and `config.toml.before-gpu`, advertises every card `nvidia-smi -L` lists as `NVIDIA-GPU=<uuid>`, sets `swarm-resource`, restarts Docker and runs `nvidia-smi -L` in `GPU_PROBE_IMAGE` (default `192.168.0.10:5000/depot-rust:1`) with `--gpus all`. `GPU_DEFAULT_RUNTIME=0` leaves `default-runtime` out, for trying whether it is needed.
* `sudo bash tools/depot-lab/mars-gpu-swarm.sh rollback` puts both files back from the backups and restarts Docker.

The script is exercised by `crates/busfactory-depot/tests/mars_gpu_swarm_657.rs` against a fake host (fake `docker`, `systemctl` and `nvidia-smi`, copies of both files), so what it writes is checked. On MARS the same edits were made by hand with the bus paused (not drained), so the script itself has not been run there, only its tests. What Docker and Swarm did with those edits is under "What ran on MARS".

## Checking it

* On the bus: `docker run --rm --gpus all <an image with nvidia-smi> nvidia-smi -L` lists the card.
* On the manager: `docker node inspect <node> --format '{{json .Description.Resources.GenericResources}}'` shows the `NVIDIA-GPU` entries.
* Through depot: set `[buses.<hostname>] gpus = N` in the fleet config, restart the coordinator, then `busfactory depot buses` should show `0/N` with no problem text, and `busfactory depot run --gpus 1 -- nvidia-smi -L` should list the card inside the passenger.

## The GPU passenger image

`gpu-amd64` is the image for passengers that ask for `--gpus`. `docker/depot-gpu/Dockerfile` builds it on top of the `depot-rust` image you already have (the base is the `BASE` build argument, so nothing new is pulled): it adds the Vulkan loader and `vulkaninfo`, a `nvidia_icd.json` that points the loader at the driver the runtime injects, and `NVIDIA_DRIVER_CAPABILITIES=compute,utility,graphics` so the runtime injects the graphics libraries and not only the compute ones. It is amd64 only, since the card is. It is opt-in: it is not in the shipped fleet defaults, because then every setup with an amd64 host would build it. Copy `docker/depot-gpu/fleet.toml` into your user or project fleet defaults to add it. The image does not set `NVIDIA_VISIBLE_DEVICES`, so a passenger without `--gpus` sees no card and Swarm's `swarm-resource` setting stays what hands cards out.

Build it natively on an amd64 host, from the repository root: `docker build -f docker/depot-gpu/Dockerfile --build-arg BASE=192.168.0.10:5000/depot-rust:3 -t 192.168.0.10:5000/depot-gpu:4 .` (the base also defaults to that reference, since setup passes none; change both if your depot-rust image has another tag). Then push it to the registry, approve it by digest in the fleet config like the others, and hand the same reference to the probe as `--gpu-image`, so the probe and the passengers run one image.

Run it with `busfactory depot run --gpus 1 --image gpu-amd64 -- sh -c 'nvidia-smi -L && vulkaninfo --summary'`. The adapter list shows the RTX 4060 on the Vulkan backend. planviewer's `issue_2179_atlas_charge` and `render_issue_691_fidelity` are the tests that need that adapter. Since 2026-12-23 the fleet's `gpu-amd64` is `depot-gpu:4`, `depot-gpu@sha256:83150a77297f0c0484c4502126855c752ac193b2bb2fdae35e38f65b51130d29`, built on `depot-rust:3` (which has `/work` owned by uid 10001). The runs below were on `depot-gpu:3` (`dd288120...`, on `depot-rust:2`); on 2026-12-24 `depot-gpu:4` ran the same checks on MARS: `vulkaninfo` and the wgpu list (passenger 01a2a556-a5aa-7175-9798-a627aa04a295) show the RTX 4060 on Vulkan as `DiscreteGpu`, `issue_2179_atlas_charge` passed (01a2a556-bd94-7137-aad3-6434e9f53ba8), and `render_issue_691_fidelity` failed the same way, top band 9.81% against 8.5% (01a2a556-d587-758d-8c95-74e68f68362e).

What the driver needs in the image: the Vulkan loader and, because the NVIDIA Vulkan driver loads `libEGL.so.1` while it starts, `libegl1`. Without `libegl1` the loader reports `Could not get 'vkCreateInstance' via 'vk_icdGetInstanceProcAddr' for ICD libGLX_nvidia.so.0` and `ERROR_INCOMPATIBLE_DRIVER`, before any device is opened (`depot-gpu:2`, built from this Dockerfile before it had the package, failed that way; the first hand-built image had it). The ICD file is not what decides it, and `gpu_image_docs_659` checks the Dockerfile installs `libegl1`.

### Run through the fleet on `depot-gpu:3`, 2026-12-23

All with `--gpus 1`, through the temporary alias `gpu-next` (since removed):

* `vulkaninfo --summary` (passenger 01a2a1e0-d03a-72b9-a13e-3ef8391e23ca): `deviceName = NVIDIA GeForce RTX 4060`, `driverName = NVIDIA`.
* wgpu 24 adapter listing (passenger 01a2a1e0-e3c3-71e6-947c-9d1b58b63730): `ADAPTER name="NVIDIA GeForce RTX 4060" backend=Vulkan type=DiscreteGpu driver="NVIDIA"`, plus the same card through GL.
* `issue_2179_atlas_charge` with `WGPU_BACKEND=vulkan` (passenger 01a2a1e0-f87f-7778-8a20-536df6eaff10): 1 passed.
* `render_issue_691_fidelity` (passenger 01a2a1e1-0c14-7406-b8cc-9c67a04ef340, `--features shell`): runs on the card, but `render_issue_691_the_shell_does_not_drift_further_from_the_main_board_captures` fails, 12.00% of the chrome differs (limit 12.5%) and the top band is at 9.81% against its 8.5%.

That last failure is a pixel comparison inside planviewer's test. It renders the egui shell with `egui_kittest` (wgpu), pastes it into `design/derived/ref/main.{light,dark}@1x.png` (the design ingest's pictures of the derived Main board, not a render by any machine) and diffs the chrome pixels. The limits are written in the test: 12.5% overall and per band 8.5% top, 11% left, 13.5% right, 18% bottom, set in #1605 just above the reading of a shell render on x86 (the ignored sibling test records 11.69% light and 11.96% dark). The card's rasteriser reads a little higher, so the top band is over its limit by 1.3 points. It is the limit against a different rasteriser, not a fault in the image or in the baseline pictures, and the 8.5% has to move in planviewer.

What the runs showed about the environment:

* Set `WGPU_BACKEND=vulkan` (`--env WGPU_BACKEND=vulkan`), as planviewer's own gate image does, so the card is picked and not the GL path.
* `error: XDG_RUNTIME_DIR is invalid or not set in the environment.` is printed during start-up and is harmless.
* planviewer pins Rust 1.100.0, which `depot-rust:2` does not carry (it has 1.89 and 1.99). The passenger has network, so `rustup toolchain install 1.100.0 --profile minimal` works, but the passenger's home is a per-passenger directory, so the `rustup`/`cargo` proxies fail with "rustup is not installed at '/home/depot/.cargo'". Put the toolchain's own bin directory first instead: `export PATH=$(dirname $(rustup which --toolchain 1.100.0 rustc)):$PATH RUSTUP_TOOLCHAIN=1.100.0`.
* A cold build of planviewer's two test targets took about 20 seconds (render) and 3 minutes (egui app) on 4 cpus.

The first image, `depot-gpu@sha256:705463c7...` (on `depot-rust:1`), was built by hand on MARS and gave the same results.

## What ran on MARS

Swarm shows `NVIDIA-GPU` on MARS and `busfactory depot buses` prints `gpus 0/1  [gpu,wgpu]` with no problem text. The resource name is `NVIDIA-GPU` and the value is the card's `GPU-<uuid>`, as above. `daemon.json` there has `"default-runtime": "nvidia"` as well; I did not try it without, so I can't say it is needed (`GPU_DEFAULT_RUNTIME=0` is the way to try).

Through the fleet, with `--gpus 1 --image gpu-amd64`:

* `nvidia-smi -L` lists `GPU 0: NVIDIA GeForce RTX 4060 (UUID: GPU-80c831e6-d88b-c06e-4ca3-bbc28775618f)` (passenger `01a2a166-4d71-7576-8190-ef3406d71209`).
* Two such passengers serialise: the second (`01a2a166-518c-73d7-929e-ee091b915281`) sat `queued` with `MARS has 0 of 1 GPUs free` while the first ran, and started about 27 seconds after it ended.
* The container has `DOCKER_RESOURCE_NVIDIA-GPU=GPU-80c8...` and `NVIDIA_VISIBLE_DEVICES=void` (passenger `01a2a167-c0b6-75ff-9e6d-7dde59098d5f`), and so does the runner process (the parent of the command).
* Without `--gpus`, the same image sees no card (passenger `01a2a167-9877-700d-a360-d722843606bc`): `NVIDIA_VISIBLE_DEVICES` is empty, there is no `/dev/nvidia*`, and `nvidia-smi` is not found.

## Rolling back

Remove the `bus-generic-resources`, `default-runtime` and `runtimes` lines you added, restart Docker, and drop `gpus` from the bus's config. Passengers that ask for cards go back to `unschedulable`.

## The health probe

Swarm advertises what `daemon.json` says, whether or not the driver still works, so depot asks the card directly. On each GPU bus, run the same `probe` that reports load for the guard service (#591), with an operator token and the two GPU flags:

```
busfactory depot probe --bus <swarm bus id> --gpu-image <image with nvidia-smi> --gpu-expect 1
```

On each report (`--interval`, 10 seconds by default) it runs `docker run --rm --pull never --gpus all <image> nvidia-smi -L` in a throw-away container, counts the cards it lists, and sends the answer to the coordinator along with the load, in the same request (`--once` reports a single time). The image has to be on the bus already, because the probe never pulls.

A failed query, or fewer cards than expected, marks the bus's cards unhealthy. The coordinator then places no GPU passenger there: the passenger stays `queued` and `status` says `; mars gpu probe failed: <why>`, CPU passengers are not affected, `busfactory depot buses` shows the reason in the GPUS column and `doctor` prints it as a warning. The next passing report clears it. A report older than 3 minutes is ignored, so a probe that has died is the same as no probe: the bus is trusted again, and one that was never probed is trusted too.

Passengers already running on the bus are not touched.

## Proving the probe on MARS

The order to follow:

1. `busfactory depot probe --bus <id> --gpu-image <the gpu-amd64 reference> --gpu-expect 1 --once`, then `busfactory depot buses` shows `0/1` with no problem text.
2. Same with `--gpu-expect 2`: `buses` and `doctor` name the shortage, a `--gpus 1` passenger stays `queued` with `mars gpu probe failed: ...`, a CPU passenger still runs.
3. Same with `--gpu-image` set to an image that is not on the bus: the query fails, same result.
4. Report with `--gpu-expect 1` again: the problem text goes and the passenger is no longer held for it.

To run it from the guard so it reports on its own, `busfactory depot guard update <bus> --gpu-image <reference> --gpu-expect 1` (see INSTALL.md). The probe asks Docker through its API (no docker CLI in the guard image), so the guard needs root and `/var/run/docker.sock`. A card query that is slow no longer holds the load report back: the loop reports load every interval and sends the card answer on its own when it arrives. A query gets 120 seconds, and the container it made is removed even when it timed out. A single timeout is not reported (the bus keeps its last answer until it expires); two in a row are.

## What is proven

On 2026-12-23, on the real fleet (coordinator on HIGARA, card on MARS, an RTX 4060), with the guard image built from this branch (`192.168.0.10:5000/depot-guard@sha256:68486ba9...`) run as one-shot services on MARS with `--once` (the fleet's guards were still the plain `alpine` ones then, see below). Times are UTC.

* 07:55 `--gpu-expect 1` with the gpu-amd64 image: `buses` shows `gpus 0/1`, no problem text, with the measured line next to it (`measured cpu 0% io 32% mem 6% load 11.01`).
* 07:57 `--gpu-expect 2`: `gpus 0/1 (the card query listed 1 of 2 cards)`. A `--gpus 1 --image gpu-amd64` passenger (01a2a1e8-617a-73b1-8b8e-69cb1a9aa8ee) stayed `queued` with `number 7 in the queue, waiting for room on a bus; MARS gpu probe failed: the card query listed 1 of 2 cards`, while a CPU passenger submitted at the same time (01a2a1e8-63df-7028-9d24-e87b9eeb7a89) ran.
* 08:06 a wrong image (`192.168.0.10:5000/depot-gpu-missing:0`): `gpus 0/1 (the card query failed: Docker responded with status code 404: No such image: ...)`, and the next `--gpus 1` passenger (01a2a1f0-61a9-7444-9a69-780d51d3e240) stayed `queued` with that reason.
* 08:00 a first `--gpus 1` passenger started at 08:00:29, when the earlier failed report (07:57) aged out of its 180 second TTL, not because a passing report cleared it. The wrong-image and passing runs after it used a new passenger for that reason.
* 08:15 `--gpu-expect 1` with the right image again: `gpus 0/1` with no text, and the queued passenger's reason lost the `gpu probe failed` part.
* A `--gpus 1` passenger that did run reported `GPU 0: NVIDIA GeForce RTX 4060 (UUID: GPU-80c831e6-d88b-c06e-4ca3-bbc28775618f)`.

What I also saw, and have not fixed: on a busy MARS (memory 99% reserved, io pressure 60 to 70%) the throw-away GPU container sometimes takes more than a minute to start. One report timed out with `Timeout error` and one with `no answer in 120s`, so a card that is fine can read as failed for as long as the next report takes. Containers from timed-out queries were left `Created` on MARS.

The material `guard update` needs is now on the live fleet (2026-12-23): a `load_only` guard entry in the tokens file, the swarm secret `depot-guard-token` and the configs `depot-ca` and `depot-guard-config`, the last naming `https://192.168.0.10:8787` because that address is in the coordinator's certificate. `depot-guard-higara` runs the guard image built from main `ec68236d` (`depot-guard@sha256:5ef87ee0...`) and `buses` shows `measured cpu 0% io 22% mem 1% load 2.41` for HIGARA. `depot-guard-mars` has run the same guard image since 23:31Z, and at 00:08Z on 2026-12-24 `buses` showed `measured cpu 65% io 0% mem 0% load 10.26` for MARS. Since 23:59Z MARS's guard runs the card probe too (`guard update mars --gpu-image <gpu-amd64> --gpu-expect 1`, lower case because the live build predates the any-case lookup), and the four steps above ran again from it with no one-shot service: `--gpu-expect 2` held a `--gpus 1` passenger (01a2a560-85c6-72b4-aa80-13d6d30ca233) with `MARS gpu probe failed: the card query listed 1 of 2 cards` while a CPU passenger ran, the wrong image gave the 404 text, and back on `--gpu-expect 1` the passenger started within a minute. Right after each update the first new task exits once with `cannot read /etc/depot/config.toml` (201) before the next one runs. The passenger image for this is `depot-gpu:4` (`depot-gpu@sha256:83150a77...`, on `depot-rust:3`), approved as `gpu-amd64` the same day.

Covered by tests with canned `nvidia-smi -L` output, a fake coordinator clock and the Docker API stand-in: the parsing of the card list, the doctor warning for a failed or short card, the placement rules, the operator-only report over HTTP (a runner token and a non-operator client token are refused and nothing changes, red with the check removed and green with it back), a card query that never answers not holding the load report back, and the log line.

The passenger log starts with `depot: GPU <value>` when the runner sees a `DOCKER_RESOURCE_*` variable (the one Swarm sets and step 5 above turns on). On MARS, with the runner in the rebuilt `gpu-amd64` image, the first line of the log is `depot: GPU GPU-80c831e6-d88b-c06e-4ca3-bbc28775618f`, followed by the `nvidia-smi -L` output (passenger `01a2a184-22db-7084-8224-e8c26cb96b8b`). An image whose runner is older than that line (the first `depot-rust:1` build) does not print it. `status` says `running with GPU <value>` too, and with the coordinator on main `ec68236d` it does: passenger 01a2a552-db4c-7386-b964-d1ac5e1b9e20 showed `running with GPU GPU-80c831e6-d88b-c06e-4ca3-bbc28775618f` while it ran. Docker 29.6.2 returns a task's cards under `GenericResources` where the API description says `AssignedGenericResources`, so the coordinator reads both.
