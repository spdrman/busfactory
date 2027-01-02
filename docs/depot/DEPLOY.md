# From two clean hosts to a working fleet (#423)

This is the long form of [INSTALL.md](INSTALL.md): two Linux machines and the machine you submit from, with TLS, firewall rules, headroom and a service file.

I've run depot on a two bus lab (Docker-in-Docker on one x86_64 box) and not on two physical hosts, so treat this walkthrough as unverified on real hardware.

| Name here | Role |
|---|---|
| `manager` | Swarm manager, coordinator and registry (a control bus: it takes no passengers unless you set `server.reserve` and make it a bus) |
| `bus` | Swarm worker, a bus of the fleet |
| client | wherever you or your drivers run `busfactory depot` |

## Before you start

* x86_64 Linux for the manager. arm64 buses run too, see [arm64 buses](#arm64-buses-and-a-bus-only-benchmarks-use).
* **Docker Engine 29 on every bus.** depot turns a passenger's swap off, which older engines can't do, so it places nothing on them. The only version I've qualified is 29.10.1.
* Names or fixed addresses both hosts and the client can resolve. Below they're `manager.lan` and `bus.lan`.
* Clocks in sync, or certificates and timestamps get odd.

## Firewall

| Port | From | To | For |
|---|---|---|---|
| 2377/tcp | bus | manager | Swarm membership |
| 7946/tcp and udp | each node | each node | Swarm node gossip |
| 4789/udp | each node | each node | Swarm overlay traffic |
| 8787/tcp | client, bus | manager | depot coordinator (TLS) |
| 5000/tcp | each node, whoever pushes images | manager | registry (TLS) |

Open them to those machines only. Never expose the Docker API over TCP.

The tunnel to a bus's Docker API needs the manager to open new outbound connections. On the UGREEN NAS the firewall blocks that for bridge containers, so the tunnel service runs on the host network; section 8 has the details.

## 1. The Swarm

```sh
docker swarm init --advertise-addr <manager-ip>          # manager
docker swarm join --token <token> <manager-ip>:2377      # worker, with the token init printed
docker node update --label-add depot.enabled=true <node>  # manager, once per node that takes passengers
```

The label is the opt-in. A bus without it never gets a passenger (change the key and value with `fleet.node_label`).

## 2. Headroom

Swarm places passengers by what they reserve, not by how busy the machine is. Anything else on a bus is invisible to it, so hold capacity back with a guard service per bus:

```sh
docker service create --detach --name depot-guard-bus --label depot.guard=true \
  --constraint node.hostname==<bus-hostname> --reserve-cpu 1 --reserve-memory 4g \
  alpine:3.20 sleep infinity
```

`--detach` makes the command return at once; without it Docker waits for the service to settle with no limit, which never happens when the bus cannot pull the image (`docker service ps depot-guard-bus --no-trunc` shows why).

The manager runs the coordinator and the registry as well, so give its guard more. Check the guards are running before you label a bus. A passenger that only fits without the guard is `unschedulable`. Dedicated buses (or dedicated VMs) are the way to get predictable results; a guard doesn't stop other processes using the machine.

## 3. Certificates

One private CA and one server certificate for the manager's name, which the coordinator and the registry can share:

```sh
openssl req -x509 -newkey rsa:4096 -sha256 -days 825 -nodes -keyout ca.key -out ca.crt \
  -subj "/CN=depot fleet CA" -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign"
openssl req -newkey rsa:2048 -nodes -keyout server.key -out server.csr -subj "/CN=manager.lan"
printf 'subjectAltName=DNS:manager.lan\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n' > server.ext
openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 397 -sha256 \
  -extfile server.ext -out server.crt
```

Keep `ca.key` off the fleet. `server.key` is mode 600 and owned by whoever reads it. Copy `ca.crt` to every bus and client.

## 4. Registry and runner image

depot only runs images pinned by digest, from a registry every bus can pull from. On the manager, with `server.crt` and `server.key` in `/etc/depot/tls`:

```sh
docker run -d --restart unless-stopped --name depot-registry -p 5000:5000 \
  -v depot-registry:/var/lib/registry -v /etc/depot/tls:/certs:ro \
  -e REGISTRY_HTTP_TLS_CERTIFICATE=/certs/server.crt -e REGISTRY_HTTP_TLS_KEY=/certs/server.key \
  -e REGISTRY_STORAGE_DELETE_ENABLED=true \
  registry:3
```

`REGISTRY_STORAGE_DELETE_ENABLED=true` is what lets `busfactory depot registry prune` delete manifests; without it the registry only grows. Use registry 3: the collection the prune runs (`garbage-collect --delete-untagged`) deletes the platform manifests under a kept multi-arch index on registry 2 (distribution#3004), and the prune refuses to collect on anything that is not a 3.x tag.

A registry that was started without deletes, on registry 2, or under another name or volume (a deployment that predates this step may call the container `registry` or keep its images in another volume such as `devq-registry`) is recreated from what it runs now, not from the command above: `busfactory depot registry prune` prints, when the registry refuses a delete, the `docker rm -f` and `docker run` that reuse the container's name, volume, ports, restart policy and `REGISTRY_*` settings and add the delete setting. It refuses to print one for a container that keeps its images in no volume or bind mount. Pulls and pushes fail between the two commands, and the images stay in the volume.

On every bus, so the daemon trusts it:

```sh
sudo install -D -m 644 ca.crt /etc/docker/certs.d/manager.lan:5000/ca.crt
```

That registry takes pushes from anyone who can reach it, so the firewall rule matters. Then build the Rust runner image from this repository, push it and take its digest:

```sh
docker build -f docker/depot-rust/Dockerfile -t manager.lan:5000/depot-rust:1 .
docker push manager.lan:5000/depot-rust:1
docker image inspect --format '{{index .RepoDigests 0}}' manager.lan:5000/depot-rust:1
```

For other toolchains, build an image that has `depot-runner` at `/usr/local/bin/depot-runner` and runs as uid 10001 (see [RUNNER.md](RUNNER.md)).

### Keeping the registry small

Run this on the Swarm manager that hosts the registry container, with the coordinator's config (`--dry-run` first):

```sh
busfactory depot registry prune --dry-run
busfactory depot registry prune
```

Before it changes anything it checks that this host is a Swarm manager and that the registry container answers `docker inspect`, and it stops when a Swarm query fails rather than reading that as "nothing in use". It keeps, per repository (trial repositories included): every digest under `[images]` and the `guard_images` of the `setup.toml` beside the config (a `setup.toml` that does not parse stops the prune), every image a Swarm service or a container on this manager runs right now (a tag reference keeps the manifest the tag points at), and the newest `cleanup.registry_keep_last` (default 3, `--keep-last N` for one run) by the image's creation time, read from the platform images (attestation manifests have no time and are skipped); an index keeps the manifests it lists. In use means this manager's services and containers only: a container on another bus, or a passenger still queued, is not seen, which is fine because passengers run approved images only. It refuses to run when the config approves no image.

The garbage collection removes every manifest no tag lists, and the registry cannot list those, so an approved or running digest whose tag has moved to a newer push would be lost. Before deleting anything the prune tags each such digest `keep-<12 hex>` in its repository (the dry run lists them as "would tag"), and it stops and names the digest when it cannot. Then it deletes the dropped manifests through the API and, only when something was deleted, collects in one script that ignores interrupts: `docker stop`, `registry garbage-collect --delete-untagged` in a one-off container on the registry's volumes, `docker start`, and a check that the registry runs again; the start is always tried, and a failure says to run `docker start depot-registry`. It refuses to collect while Swarm tasks are still starting, since they may be pulling. Pulls and pushes fail while the registry is stopped. If the host is rebooted or the process is killed with SIGKILL between the `docker stop` and the `docker start`, the registry stays stopped: `unless-stopped` does not restart a container that `docker stop` stopped, even after a reboot. Run `docker start depot-registry` (or the container's name), and `busfactory doctor --depot` shows the registry down until you do. Approved and running images are matched by repository name, whatever the host in the reference is spelled (an IP, a name, `localhost`); the prune prints a note when the approved images name another host than `--registry`. Manifests no tag lists stay in the volume until a prune that deletes something runs the collection. `--no-collect` deletes the manifests and leaves the collection for a quiet moment, `--container NAME` names a registry container that is not called `depot-registry`, `--registry host:port` and `--ca <file>` override what it reads from the approved images and `client.ca_file`. `busfactory doctor --depot` shows the registry's size and how much of it a prune would free (`registry-unused`); it reads the registry at most once an hour and keeps the numbers in the state directory.

## 5. Coordinator

Build the binary (Docker is all it needs) and install it on the manager:

```sh
tools/depot-build.sh ./dist
sudo install -m 755 dist/busfactory /usr/local/bin/.busfactory.new
sudo mv -f /usr/local/bin/.busfactory.new /usr/local/bin/busfactory
sudo useradd --system --create-home --home-dir /var/lib/depot --groups docker depot
sudo chmod 700 /var/lib/depot
```

The binary goes in under a temporary name and is renamed over the old one, never copied over it, so a process that is running the old file keeps running it. On a Mac, check the staged file with `codesign --verify <staged file>` before the rename, and if that fails sign it with `codesign --force --sign - <staged file>`: a program whose signature does not verify is killed at start, usually with exit 137 and no message, and it cannot say so itself. `busfactory doctor` has a `signature` check for the program it runs from, and `codesign --verify <path>` tells the same for one that no longer starts.

Membership of the `docker` group is as good as root on that host, so use the account for nothing else.

`/etc/depot/config.toml`:

```toml
[fleet]
name = "local"

[server]
listen = "0.0.0.0:8787"
state_dir = "/var/lib/depot/state"
tls_cert = "/etc/depot/tls/server.crt"
tls_key = "/etc/depot/tls/server.key"
tokens_file = "/etc/depot/tokens.json"
bus_url = "https://manager.lan:8787"
bus_ca = "/etc/depot/tls/ca.crt"

# For the commands you run on the manager itself.
[client]
url = "https://manager.lan:8787"
token_file = "/etc/depot/ops.token"
ca_file = "/etc/depot/tls/ca.crt"

[images.rust]
reference = "manager.lan:5000/depot-rust@sha256:<digest>"

[images.gpu-amd64]
reference = "manager.lan:5000/depot-gpu@sha256:<digest>"
platform = { arch = "amd64" }
```

`gpu-amd64` is the image for passengers that ask for `--gpus`, and the one to hand to `probe --gpu-image`. How to build it and what it needs on the bus is in docs/depot/GPU.md.

`bus_url` is what makes buses fetch your source and report results. Leave it out and a passenger runs its command on the bare image.

`/etc/depot/tokens.json`, mode 600, owned by `depot`, one token per client and at least 16 random characters each (`openssl rand -hex 32`):

```json
{"tokens": [
  {"principal": "alice", "token": "<random>"},
  {"principal": "ops", "token": "<another>", "operator": true}
]}
```

A principal sees and cancels its own passengers; an operator sees all of them. Put the operator token on its own in `/etc/depot/ops.token` (mode 600, owned by `depot`) for commands on the manager.

The coordinator reads `server.key`, so it has to be readable by `depot` (the registry container reads it too).

`/etc/systemd/system/depot.service` (an example, I haven't run it under systemd):

```ini
[Unit]
Description=depot coordinator
After=network-online.target docker.service
Wants=network-online.target
Requires=docker.service

[Service]
User=depot
SupplementaryGroups=docker
Environment=HOME=/var/lib/depot
Environment=DEPOT_CONFIG=/etc/depot/config.toml
ExecStart=/usr/local/bin/busfactory depot serve
Restart=on-failure
RestartSec=5
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths=/var/lib/depot

[Install]
WantedBy=multi-user.target
```

`HOME` matters: it's where the one-coordinator-per-fleet lock lives when `XDG_RUNTIME_DIR` isn't set.

```sh
sudo systemctl daemon-reload && sudo systemctl enable --now depot
```

## 6. The client

Put the binary on the client, plus `ca.crt` and your token in a mode 600 file. `~/.config/depot/config.toml` (or point `DEPOT_CONFIG` at it):

```toml
[client]
url = "https://manager.lan:8787"
token_file = "/home/me/.config/depot/token"
ca_file = "/home/me/.config/depot/ca.crt"
```

Image aliases are approved on the coordinator only; the client just names one.

The open depot screen and `busfactory mcp --depot` read this file again whenever it, the token file or the CA file changes, so a fixed config or a rotated token needs no restart. When a key is missing the error names the file it looked in. A team with more than one fleet adds `[coordinators.lab]` tables (same keys as `[client]`) and picks one with `--coordinator lab` (also on `busfactory doctor --depot` and `busfactory mcp --depot`).

Label a bus `depot.host=mercury` and the buses list shows that name beside the Swarm hostname (a Colima VM is `colima`, Docker Desktop `docker-desktop`), with the CPU architecture in its own column. A drained or paused bus says so, with the text of a `depot.reason` label when it has one.

`tools/depot-build.sh` makes a Linux binary. For another system build from source; I haven't qualified a non-Linux client.

## 7. Check it

```sh
# on the manager
sudo -u depot DEPOT_CONFIG=/etc/depot/config.toml busfactory doctor --depot
# from the client
busfactory depot buses                                 # both buses, minus the guards
cd some/rust/worktree
busfactory depot run --profile unit-test -- cargo test
```

The bus reasons and the registry check in `doctor` only work on the manager. Once `run` works, [ROUTING.md](ROUTING.md) makes drivers use it.

## 8. A bus's Docker API over ssh (the engine tunnel)

Saved build caches and the work volume sweep talk to each bus's own engine, through `fleet.bus_engines`. The Docker API has no password, so I never open a TCP port for it. On the live fleet the coordinator reaches MARS through an ssh-forwarded unix socket, run by a small service next to it on the manager. This is how I set it up on 2026-12-23, without the key or any token in it.

1. Build an image with nothing but the ssh client in it and push it (`FROM alpine:3.20`, `RUN apk add --no-cache openssh-client`, `ENTRYPOINT ["ssh"]`). On the live fleet that's `192.168.0.10:5000/depot-engine-tunnel:1`.
2. Make a key for the tunnel alone, in a throw-away container that writes it into a mode 700 directory: `ssh-keygen -q -t ed25519 -N "" -C depot-engine-tunnel@<manager> -f <dir>/engine_key`. Take the bus's host key with `ssh-keyscan -t ed25519 <bus>` and check its fingerprint against one you already trust.
3. Put the private key in the swarm and the host key in a config, piping the key so it never sits in a file the host account can read: `docker run --rm -v <dir>:/k:ro alpine cat /k/engine_key | docker secret create depot-engine-key -` and `docker config create depot-engine-known-hosts <known_hosts file>`. Then remove the key file.
4. On the bus, back up `~/.ssh/authorized_keys` of an account in the `docker` group and add the public key with these options:

   ```
   from="<manager address>",restrict,port-forwarding,permitlisten="127.0.0.1:9",command="/bin/false" ssh-ed25519 AAAA... depot-engine-tunnel@<manager>
   ```

   `restrict` turns everything off, `port-forwarding` turns forwarding back on, `command="/bin/false"` means a login gets no shell, and `from=` means the key only works from the manager. I tried `permitopen` to shut TCP forwarding as well, and it can't be done: OpenSSH checks `permitopen` for unix socket forwards too, and there's no way to name a socket path in it, so with it set the socket forward fails with `open failed: connect failed`. So the key can also forward TCP from the bus. It's root on the bus anyway through the Docker socket, so that adds little, but it's why `from=` is there.
5. Check it from a throw-away container on the manager: `ssh -i <key> devshell@<bus> id` exits 1 with no output, `-L 127.0.0.1:2222:127.0.0.1:22` is refused (`administratively prohibited`) only while `permitopen` is set, and `-N -L /tmp/w.sock:/var/run/docker.sock` gives a socket that `curl --unix-socket /tmp/w.sock http://d/version` answers.
6. Make a named volume and the service, on the manager:

   ```sh
   docker volume create depot-engines
   docker service create --detach --name depot-engine-tunnel --network host --constraint node.hostname==<manager> \
     --restart-condition any --restart-delay 10s \
     --secret source=depot-engine-key,target=depot-engine-key,mode=0400 \
     --config source=depot-engine-known-hosts,target=/etc/depot-engine/known_hosts,mode=0444 \
     --mount type=volume,src=depot-engines,dst=/run/depot-engines \
     <registry>/depot-engine-tunnel@sha256:<digest> -N -i /run/secrets/depot-engine-key -o IdentitiesOnly=yes \
     -o UserKnownHostsFile=/etc/depot-engine/known_hosts -o StrictHostKeyChecking=yes -o BatchMode=yes \
     -o ExitOnForwardFailure=yes -o ServerAliveInterval=15 -o ServerAliveCountMax=3 -o StreamLocalBindUnlink=yes \
     -L /run/depot-engines/<bus>.sock:/var/run/docker.sock devshell@<bus>
   ```

   A secret only reaches a service, which is why this is a service and not a plain container. `ExitOnForwardFailure` plus the restart condition means a dropped link comes back by itself, and `StreamLocalBindUnlink` clears the old socket first.

   Keep `--network host`. On the UGREEN NAS (HIGARA) the firewall's `UG_FORWARD` chain sits first in `DOCKER-USER` and drops new outbound connections from bridge containers, so a container on a bridge can reach the NAS itself but not MARS. Connections that were already open keep working, which hides it until the tunnel restarts: on 2026-12-24 a scale to 0 and back on the bridge network gave `ssh: connect to host 192.168.0.100 port 22: Operation timed out` on every retry, and after the move to the host network each scale 0 and 1 brought a new task up with the socket answering `/version`. I left the firewall alone. The host network opens no port: `ssh -L` with a socket path binds only that unix socket, made mode 0600 and owned by root, so only root on the manager and the containers that mount the `depot-engines` volume (the tunnel and the coordinator) can reach the bus's Docker API through it.
7. Mount the same volume in the coordinator (`-v depot-engines:/run/depot-engines`, which needs the container made again, see below) and name the socket in the config, then restart, since `bus_engines` is one of the keys a reload doesn't take:

   ```toml
   [fleet.bus_engines]
   MARS = "unix:///run/depot-engines/mars.sock"
   ```

   The key is the hostname as Swarm shows it.

### A bus with no engine address

A bus gets a work volume for its passengers only when `fleet.bus_engines` or `cleanup.docker_hosts` names it. On any other bus (today that is `docker-desktop`, the MacBook, and `colima`) a passenger gets no `/work` mount and no `DEPOT_WORK_DIR`, so no work volume is made and nothing piles up there. Only MARS has an engine entry on the live fleet.

To give the MacBook work volumes, its Docker engine has to be reachable from HIGARA, where the coordinator runs. That is a choice about what the Mac takes on, not a disk fix, and I haven't opened it. The way is the same as for MARS above:

* Do steps 1 to 7 with the Mac as `<bus>`: an ssh login on the Mac for the tunnel's key, `[fleet.bus_engines] docker-desktop = "unix:///run/depot-engines/docker-desktop.sock"`, and a restart. The Mac then needs ssh on and reachable from the manager (Remote Login), and the key can forward to Docker Desktop's socket rather than `/var/run/docker.sock`. `ssh -L` does not expand `~` in the remote socket path, so write `/Users/<user>/.docker/run/docker.sock`.

The real gap is a bus with only a `cleanup.docker_hosts` entry. It gets work volumes, but the driver and its sweep of leftover volumes at each start only read `fleet.bus_engines`, so it cannot remove them. A `docker_hosts` entry only lets the clean-up after each task remove a work volume that a leftover container still has mounted. The coordinator warns once per bus per start when a passenger that did mount a work volume leaves a bus with no `fleet.bus_engines` address. Give such a bus a `fleet.bus_engines` entry too.

## Deploying a new build

What I did on 2026-12-23 to move the live fleet to a new build, in this order:

1. Build the binary and the images while the fleet keeps running. On the NAS, `docker build -f docker/depot-guard/Dockerfile --target build - < src.tar` builds `busfactory` with `cargo build --release --locked -p busfactory` (a `git archive` tarball as the context, so nothing is unpacked on the host), `docker create` plus `docker cp` take the binary out, and the full guard build reuses that stage. Then `depot-rust`, push, `depot-gpu` on the pushed rust tag, and `depot-pw`. For `depot-pw` I passed the previous `depot-pw` tag as `BASE`, since its Dockerfile only adds `/work` and the runner on top, and that saved pulling the Playwright image again.
2. Wait for the fleet to go quiet: `busfactory depot queue` shows `0 queued, 0 running or starting`.
3. Stop the coordinator (`docker stop -t 30 depot-coordinator`) and copy `journal.sqlite` with its `-wal` and `-shm`, `runner.key`, `tokens.json`, `config.toml` and the old binary into one backup directory. Migrations only go forward, so that copy is the rollback. The first build with per-file luggage (#1025) adds two journal tables without a version bump; read "Going back to a build before per-file luggage" in RUNBOOK.md before you roll back past it. After this deploy each workspace sends its whole file set once, so expect one burst of uploads and journal commits (they are batched per request).
4. Rename the old container (`docker rename depot-coordinator depot-coordinator-<old build>`) instead of removing it, put the new binary in place, and `docker run` the coordinator again with the same flags plus any new mount. `docker inspect` of the old one has them all.
5. `busfactory depot restart --reason "deploy <build>: <what changed>"`, so the start that runs the new build carries a reason. It needs the docker CLI and an operator token, so I run it from a throw-away container on the manager with the host's `docker` binary and socket mounted. `busfactory depot audit` then shows the `restart_intent` and a `start` whose `intent` has the reason.
6. Approve the new image digests and make other reloadable changes with a reload (`busfactory depot reload` or `docker kill --signal=HUP depot-coordinator`). Each shows as its own `config_reload` entry.

Rolling back is the same in reverse: stop the new container and rename it, put the journal files, config, tokens and old binary back from the backup, rename the old container back and start it.

### Before the first portable passenger

Since --platform any is the default (#805), every job with a paired image is a portable passenger. A client of this build against a coordinator that does not know them falls back to the old single-arch request and says so, so the order below is a recommendation for the default and a requirement for an explicit `--platform any`. A passenger with `--platform any`, with `--class`, or on a profile with `platform = "any"`, needs every part of the fleet on a build that knows it, so the order matters:

1. The coordinator. An older one refuses such a passenger, and the client says so.
2. Every client: the binary on each machine (a Mac gets it as in "The macOS client of busfactory" below), plus a restart of each `busfactory mcp --depot` and open depot screen, since those keep running the old build. An older client can't read a `status` or `list` that holds one passenger with a second platform or a class, so one such passenger breaks those commands for everybody who still has the old build.
3. Only then `--platform any`, `--class`, or `platform = "any"` in a profile. An older build, coordinator or client, refuses to load a config file with that key.

### The macOS client of busfactory

No bus can build for macOS: every bus is a Linux engine, none has an Apple SDK, and the binary links Security.framework and AppKit, so a cross link from Linux has no way to work without one (#916). So the Mac binary is built on the Mac. That is an exception to the depot rule for this one binary (the `aarch64-apple-darwin` `busfactory` client) and for nothing else, owner-approved 2027-01-01.

1. From a worktree of the commit the coordinator was deployed from: `tools/macos-client.sh <out dir> <version>`, where the version is the next release candidate (or `BUSFACTORY_RC=<version>`, for example `0.4.4-rc3`). It refuses a version that already exists as a tag `v<version>`, locally or on origin, unless it points at the commit being built (the deploy's own `v<version>` tag), so the Mac client can carry the deploy's version. The origin check is `git ls-remote --tags origin` capped at 10 seconds of low speed, and it is skipped with a printed line when it fails. With no version it takes the `v<version>` tag that HEAD carries. It and it stamps `v<version>` and the 12 character commit into the build the way `release.yml` does (`BUSFACTORY_TAG`, `BUSFACTORY_COMMIT`), so `busfactory version` prints both. The version has to equal the one in Cargo.toml (exit 8 otherwise), so commit the bump first and the number before the parentheses agrees with the tag: `tools/check-version.sh <version>` makes that check, the tag check and the origin check for `tools/macos-client.sh` and for `BUSFACTORY_RC=<version> tools/depot-build.sh` (which also stamps the tag and commit into the Linux build), and `tools/check-version.sh --next` prints the next release candidate from the tags on this clone and on origin without creating one (#1041). `--next` refuses when v<base> is already tagged (the base is released, so bump the manifest first, exit 9). --next also carries on when origin is unreachable, with a printed line, so it can hand out a number origin already has; the origin calls run with `GIT_TERMINAL_PROMPT=0`, a 10 second low-speed cap for https and `ssh -o BatchMode=yes -o ConnectTimeout=10` for ssh. Nothing reserves an rc between `--next` and the tag, so tag it straight away: nothing reserves an rc for you. `tools/depot-build.sh` takes `DEPOT_BUILD_DOCKER_ARGS` and `DEPOT_BUILD_IMAGE`, sends the source over stdin, and with `BUSFACTORY_RC` refuses a tree with uncommitted changes (exit 10), since it stamps HEAD but packs the tree.
2. It runs exactly one `nice -n 10 cargo build --release --locked -j 2 -p busfactory`, the same build `release.yml` does for `aarch64-apple-darwin`, in its own process group. Ctrl-C, a hangup or a terminate stops the whole group, and a second build is refused while one holds the lock directory `/tmp/busfactory-macos-client.lock` (`BUSFACTORY_MAC_LOCK` moves it; a lock with no pid written counts as held). It writes only under `~/workspace/wip`, `/tmp` and `/private/tmp` (`BUSFACTORY_MAC_WRITE_ROOTS` changes that list): the out dir, `CARGO_TARGET_DIR` and `CARGO_HOME` must sit under one of them, and the lock must too, and unset they default to `<out dir>/target` and `<out dir>/cargo-home`. An exported `CARGO_HOME` outside them is refused with a message to unset it. The build runs with `TMPDIR=<out dir>/tmp`, so rustc, cc and ld leave no temp files in the system temp folder. The private registry needs no token (Cargo.lock has no package from it), so a fresh `CARGO_HOME` only downloads. rustup still lives in `~/.rustup`: the toolchain 1.89 must already be installed, or rustup installs it there.
3. It reads the Mac's free memory (`memory_pressure -Q`) before it starts and every minute while it builds. Under 15 percent free it does not start (exit 3), or it stops the whole build, cargo and everything below it, with TERM and then KILL after about 5 seconds (exit 4) and says to retry with -j 1. Don't start it while something else heavy runs on the Mac: the 2026-10-26 crash was memory exhaustion.
4. It stages `<out dir>/busfactory-macos-<version>-<commit>/busfactory` and `busfactory.sha256` (ad hoc signed when `codesign --verify` fails), prints the version and commit, and installs nothing.
5. The owner's step, because it writes outside `wip`: verify the hash, keep the old binary under a `.superseded` name and swap the new one in with a rename, so the processes running the old one keep their bytes. Then restart each `busfactory mcp --depot` and open depot screen.

```
H=<out dir>/busfactory-macos-<version>-<commit>
B=/opt/homebrew/bin/busfactory
(cd "$H" && shasum -a 256 -c busfactory.sha256) &&
n=1; while [ -e "$B.superseded.$n" ]; do n=$((n+1)); done &&
[ ! -e "$B.new" ] && cp -p "$H/busfactory" "$B.new" &&
ln "$B" "$B.superseded.$n" &&
mv -f "$B.new" "$B" &&
"$B" version
```

Fallback, Actions are off until a release: the `aarch64-apple-darwin` archive of `.github/workflows/release.yml`, which a hosted macOS runner builds with `cargo build --release --locked --target aarch64-apple-darwin -p busfactory`. For a release candidate or release, push the version to the `release` branch as docs/RELEASE.md says and on the Mac run `BUSFACTORY_VERSION=<version> BUSFACTORY_INSTALL_DIR=/opt/homebrew/bin sh install.sh` (it checks SHA256SUMS and signs ad hoc only when `codesign --verify` fails). install.sh installs to `$HOME/.local/bin` by default and the Mac client lives at `/opt/homebrew/bin/busfactory`, so pass `BUSFACTORY_INSTALL_DIR=/opt/homebrew/bin` or update that copy with `brew upgrade busfactory` (a release only), or the old one stays first on the path. For an untagged tip of main, start the workflow by hand (`workflow_dispatch`, a dry run), download the `busfactory-aarch64-apple-darwin` artifact and run `codesign --force --sign -` on it.

A cross build from a Linux bus with cargo-zigbuild was tried first and dropped on the owner's call. What retires the exception is a Mac that is a bus for native jobs, a passenger that runs its command on the host under the same journal, parcels and seat rules: the Offrig half of #852, whose gate R is still unproven.

### The macOS client of Rigyard

No bus can build for macOS: every bus is a Linux engine and none has an Apple SDK (#916). One exception to the depot rule is `tools/rigyard-mac-client.sh <out dir>`, run from inside a worktree on the Mac. It builds `busfactory-rigyard-cli` with `--features client-only`, a `rigyard` that refuses to run or queue a job on this machine (exit 222 and one line). It sends `rigyard run --host RIG` to a rig listed in `$RIGYARD_HOME/rigs.json` through Offrig (#917, task 1.2), reads the journal and can cancel. That path also needs `rigyard-wrap` next to `rigyard` (or `wrapper` in `rigs.json`) and a macOS `offrig` whose sha256 and version are in `rigs.json`. The script builds `rigyard-wrap` with the client (`cargo build --release --locked -p busfactory-rigyard-offrig --bin rigyard-wrap -j 2`), signs both the same way and stages it beside `rigyard` with its own `rigyard-wrap.sha256`. It does not fetch `offrig`, and `rigyard-wrap` has not been built on macOS yet, so the first run on the Mac is the proof.

- It checks first that the Mac keeps 4 GiB and 1 CPU free on top of what the build takes, about 2 GiB and 2 CPUs (`vm_stat`, `/usr/bin/top`), and does not start cargo when it doesn't. A relative out dir is read from where you start the script.
- The build is `nice -n 10 cargo build --release --locked -p busfactory-rigyard-cli --features client-only -j 2`. No test runs on the Mac: the tests of the feature run through the depot on Linux with `cargo test --locked -p busfactory-rigyard-cli --features client-only --test client_only_916 --test mac_script_916 --test remote_917` (after `cargo build --locked -p busfactory-rigyard-launch -p busfactory-rigyard-offrig` and `cargo build --locked --examples -p busfactory-rigyard-cli --features client-only`). Never pass `--all-features` to the tests of that crate, since the feature turns the local run path off.
- The staged file gets `codesign --verify`, and `codesign --force --sign -` only when that fails, as in section 5. It is renamed into `<out dir>/rigyard` and never copied over a running file, next to `rigyard.sha256` and `rigyard.version`, and the same for `rigyard-wrap`.
- The script installs nothing. Putting the file on `PATH` is a step of the owner.

## arm64 buses and a bus only benchmarks use

On 2026-12-24 the live fleet got two arm64 buses: the MacBook's Docker Desktop VM (`docker-desktop`, labelled `depot.host=macbook`) and Mercury's Colima VM (`colima`, `depot.host=mercury`). This is what I did and what to watch for.

* Build arm64 images on an arm64 machine. I built `depot-rust-arm64` and `depot-pw-arm64` from the usual Dockerfiles with `--platform linux/arm64` and a `BASE` (and `RUST`) that was already on the machine, and the guard with `tools/depot-guard-image.sh --push arm64 <registry>` on Mercury. Approve each one by digest with `platform = { arch = "arm64" }`. A passenger gets there with `--platform arm64` or an arm64 image alias, or because it is portable, which is the default for a paired image (a job that passes `--platform amd64` or `arm64`, asks for a GPU or whose profile names an arch is not): then the coordinator picks the arch, and `fleet.arch_share = { arm64 = 0.25 }` steers about that share of such passengers to arm64 (see RUNBOOK.md, "How the queue behaves").
* Mercury is for benchmarks only. `[buses.colima] labels = ["bench"]` says it carries the label and `exclusive = ["bench"]` says it takes only passengers that require it, so a passenger without `--require bench` never lands there, whatever its platform. An exclusive label has to be one of the bus's `labels`. A coordinator older than this refuses the key, so deploy the build first and add the key after. `buses` then shows `[bench]  queues bench`.
* The bus stays paused outside a benchmark turn (with named queues it stops resting paused, see "Switching to named queues" below). The benchmark queue (`bench-queue.sh` here) pauses it for the length of every turn, and `bench-queue.sh depot <passenger> -- <run args>` sets it active for its own turn, runs `busfactory depot run --require bench` and pauses it again. Its CPU and memory default to the whole VM (`BENCH_DEPOT_CPU`, `BENCH_DEPOT_MEMORY`).
* Docker Desktop's disk is a sparse file, so the guard inside the VM sees the VM's free space and never the Mac volume that holds `Docker.raw`. `busfactory depot guard update <bus>` mounts `/Users/Shared` read-only at `/host-volume` in the guard of a node named `docker-desktop`, the probe reports that mount's free space, and the free-space floor applies to it. `/Users/Shared` is on the Mac's Data volume next to `Docker.raw`, exists on every Mac and holds no secrets (a mount of `/Users` would hand the guard `~/.ssh` and the tokens, since Docker Desktop serves shared folders with the Mac user's permissions). The probe is the `busfactory` binary in the guard image, so a new image is needed: deploy the coordinator, build an arm64 guard image on an arm64 machine with `tools/depot-guard-image.sh --push arm64 <registry>` (Mercury), put its digest under `[guard_images]` `arm64` in setup.toml, run `busfactory depot guard update macbook` on the manager with a client from this build, and check that `busfactory depot buses` shows the `host volume` line. If Docker Desktop refuses the share, `docker service update --mount-rm /host-volume depot-guard-macbook` takes it off again. Colima on Mercury has the same blind spot and is not covered.
* Colima's guard is `depot-guard-mercury` with no seat reservation: the queue ignores containers with that name, and a seat reservation would keep an 8 CPU benchmark from fitting. Created while the bus is paused, its task waits as Pending until the next turn, and `busfactory depot guard update mercury` returns at once instead of waiting for it. The MacBook's guard is `depot-guard-macbook` and holds back 2 CPUs and 8 GiB for the other docker work on that machine.
* When I did this the MacBook's VM had 28 GiB of a 32 GiB machine, and it restarted under an image build with swap nearly full. Keep heavy builds off that bus, or give the VM less memory.

## Switching to named queues

This is the order for the live fleet on HIGARA, and the live steps are the owner's to run. Nothing here is done by the build: the config change is the last step and is made by hand. Lending does nothing until Mercury stops resting paused (step 2).

1. **Build first, tables second.** Deploy a build that has the queues (journal version 102 or later) with "Deploying a new build" above, and only then add `[queues]` to the config. A coordinator from before the queues refuses to load the tables, and so does any client or `busfactory depot` command that reads that config file. Never put the new keys in a config an old binary reads: keep one copy for the new build and leave the old one as it was, and update the clients (and restart each `busfactory mcp --depot` and open depot screen) before the file is shared. The build that fixes the swarm driver warning (#956) goes out before this, not with it.
2. **Write down what state Mercury is really in, before changing it.** Run `busfactory depot buses` and `docker node ls` on the manager and keep the lines for `colima`. It is in one of two states: paused, resting between benchmark turns (`bench-queue.sh` pauses it for every turn), or active and taking ordinary passengers with the bench label off. That decides what the switch does. From paused, Mercury becomes active and the switch adds arm64 room: borrowers ride it whenever the bench queue is idle. From active with the label off, it takes room away, because a benchmark that waits or runs now keeps the ordinary passengers off it and reclaims it from them. `bench-queue.sh` lives outside this repo and keeps pausing Mercury for its own direct turns, so until it stops doing that #951 still looks unfixed: a bus it paused takes no borrower, whatever the config says. Settle that before the switch, then set the resting state with `docker node update --availability active <node>` on the manager, and check `depot buses` shows the bus as eligible.
3. **Measure the day before.** From `busfactory depot status --json` take, for the fleet (`load`) and for `default` (the only queue there is, at `load.queues.default`), `finished_per_hour`, and the p50 of `queue_wait_ms_day` (it needs 5 samples; otherwise note it is absent). Count the passengers finished in that day per arch from `busfactory depot passengers --state succeeded` and each one's `request.platform` in `status --json`. Keep the output in the scratch folder. Meanings are in [NUMBERS.md](NUMBERS.md).
4. **Back up, then time the migration on a copy.** Stop nothing yet. In a quiet moment take the backup from RUNBOOK.md, "Backup and restore". Copy the journal files of that backup (`journal.sqlite`, `-wal`, `-shm`) into a scratch folder, and in a container with sqlite 3.35 or newer run `PRAGMA user_version;` on the copy. Below 101 the copy still lacks the queue column; below 102 it lacks the statistics indexes and two columns (the build with P13, #993). Time the statements the new build runs at open, on the copy:

   ```sh
   time sqlite3 journal.sqlite "ALTER TABLE passengers ADD COLUMN queue TEXT NOT NULL DEFAULT 'default'; CREATE INDEX passengers_queue ON passengers (queue);"
   time sqlite3 journal.sqlite "CREATE INDEX trips_finished ON trips (finished_ms) WHERE finished_ms IS NOT NULL; CREATE INDEX trips_started ON trips (started_ms) WHERE started_ms IS NOT NULL; CREATE INDEX passengers_created ON passengers (created_ms); ALTER TABLE passengers ADD COLUMN expected_run_ms INTEGER; ALTER TABLE passengers ADD COLUMN submit_group TEXT;"
   ```

   Run only the statements the copy still lacks. The time is the length of the coordinator's restart gap on top of a normal restart. The backfill of unfinished passengers into their queues is one transaction over the unfinished rows and is small next to that. Remove the scratch folder when done. The way back for each version is in RUNBOOK.md, "Install and upgrade".
5. **Deploy the build** (the restart carries its reason: `busfactory depot restart --reason "queues: <build>"`), and check `busfactory doctor --depot` and one real passenger. The fleet now has the derived queues: `default` plus one queue per exclusive label, so `bench` already exists with no lending.
6. **Put the tables in the config on HIGARA** and reload it (`busfactory depot reload`). The real tables for today's fleet, where `colima` is Mercury:

   ```toml
   [queues.default]
   priority = 50

   [queues.bench]
   buses = ["colima"]
   requires = ["bench"]
   priority = 100
   max_running_per_bus = 1
   lend_to = ["default"]
   reclaim_grace_seconds = 120
   settle_seconds = 30
   ```

   `[buses.colima]` keeps `labels = ["bench"]` and `exclusive = ["bench"]`, so only a bench passenger starts there on its own and the rest arrive by borrowing. `default` needs no `buses`: every bus no queue names belongs to it. Share instead of lend for any other bus that does not have to be alone (RUNBOOK.md, "Sharing a bus or lending it"). Check `busfactory depot queue` prints a `queue default` block and a `queue bench` block, with `colima` as a `bus` row in both: `member` in the `bench` block always, and in the `default` block `lent by bench` while it is free to borrow and `kept for bench` while bench holds it (a benchmark queued or running, or the bus not ready), and `busfactory depot buses` shows `queues bench` and `lent to default`.
7. **Measure the day after**, the same way as step 3, now per queue (`load.queues.default` and `load.queues.bench` in `status --json`), and write both days next to each other in the issue. The per queue advice says "not enough data" for about a week, because the history before the migration is all in `default`.

Going back: remove the `[queues]` tables and reload, which drops lending at once (borrowers on the bus finish where they are), then the journal way back in RUNBOOK.md if the build itself goes back.

## Heavy slots on MARS

Once the coordinator runs this build, change the MARS entry in the coordinator's config on HIGARA to the line below (I do not edit the live config from a build session). A coordinator older than this build refuses the word loudly when it loads or reloads the config, so deploy the build before the config.

```
[buses.mars]
disk_slots = "auto"
```

A bus keeping a number keeps it as a ceiling. The MacBook and Mercury can stay on their numbers.

## Resource profiles

| Profile | CPUs | Memory | Execution timeout |
|---|---:|---:|---|
| `lint` | 1 | 2 GiB | 10 min |
| `unit-test` | 2 | 4 GiB | 30 min |
| `build` | 4 | 8 GiB | 45 min |
| `integration` | 4 | 8 GiB | 45 min |
| `e2e` | 4 | 16 GiB | 60 min |
| `release-build` | 8 | 16 GiB | 90 min |

A passenger has to fit on one bus after the guard. Add or replace profiles in the config:

```toml
[profiles.small-test]
cpu = 1
memory = "2GiB"
execution_timeout_seconds = 900
image = "rust"
```