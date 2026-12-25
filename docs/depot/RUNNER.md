# The depot runner and the Rust bus image (#416)

`depot-runner` is the only thing the coordinator starts in a passenger container. It runs one trip and
ends.

## What a service has to give it

| What | How |
|---|---|
| Coordinator address | `DEPOT_COORDINATOR_URL`, `https://` (plain `http` is accepted for loopback only) |
| Trip | `DEPOT_TRIP_ID` |
| Passenger token | Swarm secret mounted as `/run/secrets/depot-token` |
| Fleet CA | Swarm secret mounted as `/run/secrets/depot-ca`. When present it is the only CA trusted |
| Command | `/usr/local/bin/depot-runner`, with `init` on |

The coordinator makes both secrets for each trip and removes them with the service. They are
mounted read-only, owned by uid 10001 with mode 0400, so a runner image has to run as uid 10001
(the reference image does). The passenger runs as that user too and can read them (see below). The endpoints the runner calls are listed in
`busfactory-depot-core`'s `report` module, and the coordinator serves them (see [RESULTS.md](RESULTS.md)).

## What it does

It fetches the trip's manifest and luggage, checks and extracts the luggage into a directory
only it can read, and runs the argv directly, never through a shell. The command gets `PATH`, `LANG`,
`LC_ALL`, `TZ`, `CARGO_HOME`, `RUSTUP_HOME` and `RUSTUP_TOOLCHAIN` from the image, a private `HOME`
and `TMPDIR`, and whatever the passenger asked for. No `DEPOT_` variable reaches it.

The command leads its own process group. On the deadline or on TERM the group gets TERM, then KILL
five seconds later, and anything still in the group is killed when the command ends. Output goes to
the coordinator in numbered chunks, up to the passenger's limit, and to the container's own streams. Each
stream keeps its own order; stdout and stderr are read apart, so one can cut into the other's line.

| Ended by | `termination` in the report | Runner's exit code |
|---|---|---|
| the command | `exited` | the command's |
| a signal that wasn't ours | `signalled` | 128 + signal |
| the deadline | `timed_out` | 204 |
| TERM or INT to the runner | `cancelled` | 203 |
| a luggage that fails its checks | `luggage_invalid` | 205 |
| a program that can't be started | `spawn_failed` | 127 |
| no coordinator, bad token, report refused | no report | 205 |

An image the registry can't serve never starts a runner, so there is no report. A missing image ends
`rejected`, and so does a registry that refuses the connection. A registry address that drops packets didn't reach any final state in ten minutes in the
lab, so only the queue timeout ends such a passenger (see [SWARM.md](SWARM.md)). No report means no success, whatever the container says. `oom_killed` in the report comes
from the container's cgroup, so it also covers a child that was killed while the command carried on.

## When the coordinator is away

The runner writes the command's output to a spool file in its work directory as it arrives, and a
separate task sends it. Every reply to `POST /logs` carries `{"stored_seq": N}`, the highest chunk the
coordinator has stored without a hole, and the runner sends again from `N + 1`. A coordinator that
sends no body counts as having everything. The command is never held up by a coordinator that does not answer.

Requests that fail with no connection, a 5xx, a 429 or a 408 are tried again with a backoff that grows from 0.2 s
to 30 s, and the runner stays alive holding its seat reservation for `limits.report_retry_seconds` (30 minutes)
after the command ends. Before it posts the report it prints it as its last stdout line, `depot-report <hmac> <json>`,
signed with the trip's token. If the coordinator was away for longer, it reads that line from the service's
last log lines before removing the service, and fills gaps in the stored output from the engine's copy when
that starts with exactly what is stored. With neither, the trip is `outcome_unknown`, and a report that still
arrives within `limits.report_grace_seconds` (6 hours) settles it.

Every runner and client request carries `depot-protocol: N`. The coordinator serves only its own N (3), a request
without the header or with another number gets 426, and puts its own N in every reply. A stopping coordinator answers 503 with
`Retry-After` for five seconds before it exits, and `wait` and `logs --follow` keep reconnecting until the passenger settles.

## What the container may do

The reference image (`docker/depot-rust/Dockerfile`) runs as uid 10001 with no capabilities. The
toolchain directories stay writable, as in the upstream Rust image: a container runs one trip, so
whatever a passenger changes there goes with it. The service gets no Docker socket, no privileged mode and no host
mounts; the only things mounted in from outside are its two secrets. The default seccomp profile is on
(in the lab). depot's Swarm backend sets `no-new-privileges` on its services, so the setuid programs in the base image gain nothing. It has the network its Swarm bus gives it, so a passenger can
reach whatever that bus can reach unless the operator restricts it.

The command runs as the same user as the runner, so it can read the passenger token. The token is good for
its own trip only: a hostile passenger can lie about itself, not about anybody else. Run only source you
would run on a build machine.

## Toolchains in the image

Build from the repository root with `docker build -f docker/depot-rust/Dockerfile -t depot-rust .`, push it
to the fleet's registry and approve it by digest, never by tag. The `TOOLCHAINS` build argument (default
`"1.89 1.99"`) names the toolchains baked in, so a project that pins one of them does not download it at
passenger time. `rustup` and the cargo proxies are copied under the image's `CARGO_HOME`, which rustup insists
on, and the build ends with `check-rustup.sh` as uid 10001: it lists the toolchains, fails if one of
`TOOLCHAINS` is missing, and installs one into a scratch `RUSTUP_HOME` the way a passenger would.

Name the same toolchains in the fleet's config, so `run` and `submit` can warn when the source pins
a toolchain the image lacks:

```toml
[images.rust]
reference = "registry.example/depot-rust@sha256:..."
toolchains = ["1.89", "1.99"]
```

An image with no `toolchains` is never warned about.

## Caches

A profile can ask for named caches:

```toml
[profiles.unit-test]
cpu = 2
memory = "4GiB"
execution_timeout_seconds = 1800
caches = ["cargo-registry", "sccache"]
```

`cargo-registry` mounts `CARGO_HOME/registry` and `CARGO_HOME/git`, which cargo locks itself, so passengers
sharing them are fine. `sccache` mounts `/home/depot/.sccache` and sets `SCCACHE_DIR`, `RUSTC_WRAPPER=sccache`
and a 10G `SCCACHE_CACHE_SIZE`. A name the fleet doesn't know is a config error.

The coordinator names each volume after the fleet, the principal and the cache, so one person's passengers never
read what another's wrote, and Swarm makes each volume on the bus the passenger lands on. Volumes carry the
`depot.managed`, `depot.fleet` and `depot.cache` labels for the disk budget and cleanup work. When `sccache` is on, the
report's `cache` object gives `hits` and `misses` plus `compile_ms`, `cache_read_ms` and `cache_write_ms` (time
spent compiling the misses, reading hits and writing entries) from `sccache --show-stats`, taken before the
command's process group is cleaned up.

## Limits for now

Luggage over 1 GiB are refused. A passenger without a profile that asks for caches has none: the image has no
dependency cache of its own.
