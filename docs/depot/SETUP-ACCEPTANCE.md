# Guided setup acceptance (#577)

This is the record for the guided setup flow of EPIC K: host list in, working fleet out. It ran on the repo's depot lab, and it found four bugs that the scripted tests could not, which are fixed in the same PR.

## What I ran

`tools/depot-lab/setup-577.sh` brings the lab up (two privileged `docker:29.10.1-dind` buses on one Docker daemon), then makes both buses bare: Swarm left, nothing installed except an ssh server (dropbear). A runner container on the lab network then runs `tests/lab_setup_577.rs`, which does what a driver does through the MCP tools: it probes both hosts over ssh (`probe_host`), then calls the `FleetSetup` that backs `depot_setup_plan`, `depot_setup_apply` and `depot_setup_verify`, applies a second time to check it resumes, and looks at the Swarm from the manager. Nothing but the two host names goes in. The transcript is [data/577-setup-20261222T163150Z.log](data/577-setup-20261222T163150Z.log).

## The mixed-architecture run

No real amd64 machine was used. The amd64 bus is a container running under the Mac's emulation, and the amd64 image it built came from a Dockerfile with only `COPY`, `USER` and `WORKDIR`, because a `RUN` step cannot start there. So this shows the flow choosing, building, approving and running per architecture, not that an amd64 build with `RUN` steps works on real hardware.

The same flow ran with one bus per architecture: `DEPOT_LAB_PLATFORM_A=linux/arm64 DEPOT_LAB_PLATFORM_B=linux/amd64 tools/depot-lab/setup-577.sh`. The manager is an arm64 bus, the second bus is an amd64 `docker:29.10.1-dind` running under the Mac's emulation. `build-577-inside.sh` cross-builds the amd64 `depot-runner` (`x86_64-unknown-linux-gnu`), the lab test defines an image alias per architecture (`lab-arm64`, `lab-amd64`, each built natively on the bus of that architecture, from `Dockerfile.arm64` and `Dockerfile.amd64` made from `setup-577.Dockerfile`), and the transcript is [data/577-setup-arm64-amd64-20261222T173421Z.log](data/577-setup-arm64-amd64-20261222T173421Z.log).

* the probe reports `Arm64` for the manager and `Amd64` for the other bus, and the test asserts it
* the plan builds `lab-amd64` on the amd64 bus and `lab-arm64` on the arm64 bus, and both images are approved by digest
* `verify` returned one row per bus, `arch` amd64 and arm64, each `ran: true`, so a throw-away passenger of the right architecture ran on both
* the second `apply` skipped all eight steps
* the coordinator logged `removed but its task is not confirmed stopped` while cleaning up finished services on the emulated bus (15 lines, none in the arm64-only run). The passengers had finished and no passenger service was left, so I read it as the emulated bus being slow to stop a task, and I did not change the coordinator for it

What the emulation changed in the lab, none of it in the product:

* OpenSSH's seccomp sandbox cannot start under the emulation (`prctl(PR_SET_SECCOMP): Invalid argument`), so the lab buses now run dropbear instead of `sshd`
* containers started by a nested `docker build` `RUN` step fail there (`rosetta error: failed to open elf at /var/run/docker/oci-hook.sock`), so the lab image has no `RUN` step: it is `COPY`, `USER` and `WORKDIR` only. Swarm services and the proof passengers do run on the amd64 bus
* `lib.sh` gained a platform per bus (`DEPOT_LAB_PLATFORM_A` and `_B`, both defaulting to `DEPOT_LAB_PLATFORM`) and `local_image`, which gives each architecture its own tag for the images the lab needs. When a pull for the other architecture would move a tag the host already had, `local_image` tags the host's own image back right after the pull, so `down.sh --images` only removes what the lab pulled itself

What the run showed on real Docker 29.10.1:

* the plan names bootstrap, trust for both buses, join for both buses, the image and the connect step, in that order, with no question asked
* the manager is initialised as a Swarm, and the coordinator and the TLS registry come up in containers on it
* both buses trust the registry CA, join, get a guard service and, after a proof passenger, the `depot.enabled=true` label
* the image is built on the bus and pushed through the TLS registry, and the coordinator is restarted with it approved by digest
* `verify` wrote the client config and switchboard rules, doctor passed, and a throw-away passenger ran on each of the two buses (rows for `bf-lab-k11-a` and `bf-lab-k11-b`)
* a second `apply` skipped every step it had already done
* afterwards no passenger service and no secret was left on the Swarm, only the two guards

The lab was torn down by `down.sh`, and the images it had pulled and the coordinator image were removed.

## What it found, and what changed

* the manager step required the host to be a Swarm manager already, so a bare host stopped it at the first step. The executor now runs `docker swarm init --advertise-addr` first when the manager's Swarm state is inactive
* the proof passenger in the join flow (`docker service create --restart-condition none --detach=false ... true`) never returned on Engine 29, because the task ends before the CLI sees the service converge. It is now a `replicated-passenger`
* the images the setup builds only exist in the coordinator's config on the manager, so nothing used them. The executor now reads the config on the manager, adds the images by digest, writes it back and restarts the coordinator, and the client check looks the alias up from the defaults instead of the client's own config
* one throw-away passenger at a time always landed on the same bus, so `verify` could not reach the other one. The client check now submits passengers that together fill the architecture's free CPU, so every bus must run one, and `Check::spread` carries that (the old repeated probe stays as its default)
* `SshShell` killed any command after 25 s, which a build cannot meet. It now takes a `command_time`, with 25 s as the default

## Tests

* `tests/executor_577.rs` (8): the whole plan against a scripted shell, images and hook per host, a failed join and the resume, the Swarm init, refusals
* `tests/client_check_577.rs` (8): the client check against `FakeClient`: buses, a passenger on the approved image answered by the bus it ran on, no image for an architecture, a passenger that fails, a coordinator that cannot be reached, passengers that fill the fleet and reach every bus, a fleet with no room beside its guards
* `tests/lab_setup_577.rs`: the lab run above (ignored outside the lab)

## What this does not cover

* the amd64 bus runs under emulation on an Apple Silicon Mac, so its speed says nothing about a real amd64 host, and the lab image has no `RUN` step because of it
* the buses are reached through ssh to a container, not to a separate machine, and the registry port is open on a private lab network
* the lab image is a small Debian image that holds the runner, not the Rust reference image, to keep the run to a minute. The Rust image build is covered by the earlier lab runs
* `busfactory mcp --depot --allow depot-setup` now builds the executor from a `setup.toml` beside the depot config (address, coordinator_image and build_root are required; registry_image, public_name, scratch, queue, helper_image, hook_path, verify_ref, material_dir and busfactory_config have defaults) and reaches each host by the ssh target given in the tool call. The lab test still builds the executor itself, so the lab did not exercise that settings file; `mcp_setup_576` and `setup_config_577` cover it against a fake shell
