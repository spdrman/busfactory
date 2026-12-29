# What the live run needs

The live acceptance lines (destination, files, streams, disconnects) need one Linux machine that only the operator can reach. I have none and I did not ask for one: the machine, who owns it and who may approve it are UNKNOWN here, and the revised issue text is where they get settled. Everything else is built and proven without it.

## Requirements for that machine

- Linux, x86_64 or aarch64 (the worker is a static musl binary for either), with Docker or Podman running.
- A dedicated unprivileged account whose only extra right is access to the container socket. No other service, no personal data, no other project on it.
- One SSH key made for this run, kept off any shared agent, with the machine reachable only by the operator. The key and host name are given through `RY03_HOST` in the operator's own shell and are never written to a file in the repo.
- Free space for a base image and a 256 MiB write-back payload, and the right to stop the container and drop the network on it (the disconnect cases).

## What gets installed, and by whom

- On the client side only: the pinned release archive for v0.11.3, checked against its published `.sha256` before it is unpacked (`scripts/depot-offrig-job.sh` already checks all four archives, job in `EVIDENCE.md`). The client runs with `OFFRIG_NO_TELEMETRY=1`, `DO_NOT_TRACK=1` and `OFFRIG_NO_UPDATE_NOTIFIER=1` from the first command; `scripts/lib.sh` exports them for every call.
- On the spare machine: nothing. The client injects `offrigd` into a container on first use (INSPECTED, finding I13).
- A source build of the same commit (no telemetry keys compiled in) is the alternative client; both are built the same way in the depot.

## Hooks the operator provides

The harness never connects anywhere by itself. For the remote half of each disconnect case the operator sets these to commands that act only on the test rig, and an unset hook is recorded as UNKNOWN:

- `RY03_HOOK_STOP_CONTAINER`, `RY03_HOOK_DROP_NET`, `RY03_HOOK_RESTORE`, `RY03_HOOK_REMOTE_PS` (a process listing of the test container).
- `RY03_HOST` (only used to find the client's own SSH processes), `RY03_ALLOWED_PEERS`, `RY03_SCRUB_WORDS`.

## Run and roll back

`scripts/setup-rig.sh`, then `scripts/run-all.sh`, then `scripts/scrub.sh <evidence> <copy>`, then `scripts/rollback.sh` (`offrig sandbox rm`, `offrig snap ls` and `rm`, `offrig daemon stop`, `offrig rig rm`). The machine goes back to its prior state because nothing but the injected container was ever put on it.

## Not done, on purpose

No timed measurement, no benchmark and no bench turn: the 90 second sleeps and the 256 MiB payload are there to open a window for the disconnect, not to measure speed.
