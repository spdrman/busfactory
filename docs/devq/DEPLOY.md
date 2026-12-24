# From two clean hosts to a working pool (#423)

This is the long form of [INSTALL.md](INSTALL.md): two Linux machines and the machine you submit from, with TLS, firewall rules, headroom and a service file.

I've run devq on a two node lab (Docker-in-Docker on one x86_64 box) and not on two physical hosts, so treat this walkthrough as unverified on real hardware.

| Name here | Role |
|---|---|
| `manager` | Swarm manager, coordinator and registry (a control node: it takes no jobs unless you set `server.reserve` and make it a worker) |
| `worker` | Swarm worker |
| client | wherever you or your agents run `busfactory --devq` |

## Before you start

* x86_64 Linux on both hosts. I haven't qualified arm64.
* **Docker Engine 29 on every node.** devq turns a job's swap off, which older engines can't do, so it places nothing on them. The only version I've qualified is 29.10.1.
* Names or fixed addresses both hosts and the client can resolve. Below they're `manager.lan` and `worker.lan`.
* Clocks in sync, or certificates and timestamps get odd.

## Firewall

| Port | From | To | For |
|---|---|---|---|
| 2377/tcp | worker | manager | Swarm membership |
| 7946/tcp and udp | each node | each node | Swarm node gossip |
| 4789/udp | each node | each node | Swarm overlay traffic |
| 8787/tcp | client, worker | manager | devq coordinator (TLS) |
| 5000/tcp | each node, whoever pushes images | manager | registry (TLS) |

Open them to those machines only. Never expose the Docker API over TCP.

On the UGREEN NAS (HIGARA) the firewall's `UG_FORWARD` chain sits first in `DOCKER-USER` and drops new outbound connections from bridge containers, so a container on a bridge can reach the NAS itself but not MARS or the router. Connections that were already open keep working, which hides it until something restarts. That's why the engine tunnel service runs with `--network host` (`docker service create --network host ...`, plus `--constraint node.hostname==HIGARA` and `--restart-condition any`); the socket it makes still lands in the `devq-engines` volume at `/run/devq-engines/mars.sock`, so nothing changes for the coordinator. I left the firewall alone. On 2026-12-24 a scale to 0 and back with the bridge network gave `ssh: connect to host 192.168.0.100 port 22: Operation timed out` on every retry, and after the move to host network each scale 0 and 1 brought a new task up with the socket answering `/version`.

## 1. The Swarm

```sh
docker swarm init --advertise-addr <manager-ip>          # manager
docker swarm join --token <token> <manager-ip>:2377      # worker, with the token init printed
docker node update --label-add devq.enabled=true <node>  # manager, once per node that takes jobs
```

The label is the opt-in. A node without it never gets a job (change the key and value with `pool.node_label`).

## 2. Headroom

Swarm places jobs by what they reserve, not by how busy the machine is. Anything else on a node is invisible to it, so hold capacity back with a guard service per node:

```sh
docker service create --name devq-guard-worker --label devq.guard=true \
  --constraint node.hostname==<worker-hostname> --reserve-cpu 1 --reserve-memory 4g \
  alpine:3.20 sleep infinity
```

The manager runs the coordinator and the registry as well, so give its guard more. Check the guards are running before you label a node. A job that only fits without the guard is `unschedulable`. Dedicated workers (or dedicated VMs) are the way to get predictable results; a guard doesn't stop other processes using the machine.

## 3. Certificates

One private CA and one server certificate for the manager's name, which the coordinator and the registry can share:

```sh
openssl req -x509 -newkey rsa:4096 -sha256 -days 825 -nodes -keyout ca.key -out ca.crt \
  -subj "/CN=devq pool CA" -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign"
openssl req -newkey rsa:2048 -nodes -keyout server.key -out server.csr -subj "/CN=manager.lan"
printf 'subjectAltName=DNS:manager.lan\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n' > server.ext
openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 397 -sha256 \
  -extfile server.ext -out server.crt
```

Keep `ca.key` off the pool. `server.key` is mode 600 and owned by whoever reads it. Copy `ca.crt` to every node and client.

## 4. Registry and runner image

devq only runs images pinned by digest, from a registry every node can pull from. On the manager, with `server.crt` and `server.key` in `/etc/devq/tls`:

```sh
docker run -d --restart unless-stopped --name registry -p 5000:5000 \
  -v devq-registry:/var/lib/registry -v /etc/devq/tls:/certs:ro \
  -e REGISTRY_HTTP_TLS_CERTIFICATE=/certs/server.crt -e REGISTRY_HTTP_TLS_KEY=/certs/server.key \
  registry:2
```

On every node, so the daemon trusts it:

```sh
sudo install -D -m 644 ca.crt /etc/docker/certs.d/manager.lan:5000/ca.crt
```

That registry takes pushes from anyone who can reach it, so the firewall rule matters. Then build the Rust runner image from this repository, push it and take its digest:

```sh
docker build -f docker/devq-rust/Dockerfile -t manager.lan:5000/devq-rust:1 .
docker push manager.lan:5000/devq-rust:1
docker image inspect --format '{{index .RepoDigests 0}}' manager.lan:5000/devq-rust:1
```

For other toolchains, build an image that has `devq-runner` at `/usr/local/bin/devq-runner` and runs as uid 10001 (see [RUNNER.md](RUNNER.md)).

## 5. Coordinator

Build the binary (Docker is all it needs) and install it on the manager:

```sh
tools/devq-build.sh ./dist
sudo install -m 755 dist/busfactory /usr/local/bin/busfactory
sudo useradd --system --create-home --home-dir /var/lib/devq --groups docker devq
sudo chmod 700 /var/lib/devq
```

Membership of the `docker` group is as good as root on that host, so use the account for nothing else.

`/etc/devq/config.toml`:

```toml
[pool]
name = "local"

[server]
listen = "0.0.0.0:8787"
state_dir = "/var/lib/devq/state"
tls_cert = "/etc/devq/tls/server.crt"
tls_key = "/etc/devq/tls/server.key"
tokens_file = "/etc/devq/tokens.json"
worker_url = "https://manager.lan:8787"
worker_ca = "/etc/devq/tls/ca.crt"

# For the commands you run on the manager itself.
[client]
url = "https://manager.lan:8787"
token_file = "/etc/devq/ops.token"
ca_file = "/etc/devq/tls/ca.crt"

[images.rust]
reference = "manager.lan:5000/devq-rust@sha256:<digest>"

[images.gpu-amd64]
reference = "manager.lan:5000/devq-gpu@sha256:<digest>"
platform = { arch = "amd64" }
```

`gpu-amd64` is the image for jobs that ask for `--gpus`, and the one to hand to `probe --gpu-image`. How to build it and what it needs on the node is in docs/devq/GPU.md.

`worker_url` is what makes workers fetch your source and report results. Leave it out and a job runs its command on the bare image.

`/etc/devq/tokens.json`, mode 600, owned by `devq`, one token per client and at least 16 random characters each (`openssl rand -hex 32`):

```json
{"tokens": [
  {"principal": "alice", "token": "<random>"},
  {"principal": "ops", "token": "<another>", "operator": true}
]}
```

A principal sees and cancels its own jobs; an operator sees all of them. Put the operator token on its own in `/etc/devq/ops.token` (mode 600, owned by `devq`) for commands on the manager.

The coordinator reads `server.key`, so it has to be readable by `devq` (the registry container reads it too).

`/etc/systemd/system/devq.service` (an example, I haven't run it under systemd):

```ini
[Unit]
Description=devq coordinator
After=network-online.target docker.service
Wants=network-online.target
Requires=docker.service

[Service]
User=devq
SupplementaryGroups=docker
Environment=HOME=/var/lib/devq
Environment=DEVQ_CONFIG=/etc/devq/config.toml
ExecStart=/usr/local/bin/busfactory --devq serve
Restart=on-failure
RestartSec=5
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths=/var/lib/devq

[Install]
WantedBy=multi-user.target
```

`HOME` matters: it's where the one-coordinator-per-pool lock lives when `XDG_RUNTIME_DIR` isn't set.

```sh
sudo systemctl daemon-reload && sudo systemctl enable --now devq
```

## 6. The client

Put the binary on the client, plus `ca.crt` and your token in a mode 600 file. `~/.config/devq/config.toml` (or point `DEVQ_CONFIG` at it):

```toml
[client]
url = "https://manager.lan:8787"
token_file = "/home/me/.config/devq/token"
ca_file = "/home/me/.config/devq/ca.crt"
```

Image aliases are approved on the coordinator only; the client just names one.

The open devq screen and `busfactory mcp --devq` read this file again whenever it, the token file or the CA file changes, so a fixed config or a rotated token needs no restart. When a key is missing the error names the file it looked in. A team with more than one pool adds `[coordinators.lab]` tables (same keys as `[client]`) and picks one with `--coordinator lab` (also on `busfactory doctor --devq` and `busfactory mcp --devq`).

Label a node `devq.host=mercury` and the workers list shows that name beside the Swarm hostname (a Colima VM is `colima`, Docker Desktop `docker-desktop`), with the CPU architecture in its own column. A drained or paused node says so, with the text of a `devq.reason` label when it has one.

`tools/devq-build.sh` makes a Linux binary. For another system build from source; I haven't qualified a non-Linux client.

## 7. Check it

```sh
# on the manager
sudo -u devq DEVQ_CONFIG=/etc/devq/config.toml busfactory doctor --devq
# from the client
busfactory --devq workers                                 # both nodes, minus the guards
cd some/rust/worktree
busfactory --devq run --profile unit-test -- cargo test
```

The node reasons and the registry check in `doctor` only work on the manager. Once `run` works, [ROUTING.md](ROUTING.md) makes agents use it.

## Resource profiles

| Profile | CPUs | Memory | Execution timeout |
|---|---:|---:|---|
| `lint` | 1 | 2 GiB | 10 min |
| `unit-test` | 2 | 4 GiB | 30 min |
| `build` | 4 | 8 GiB | 45 min |
| `integration` | 4 | 8 GiB | 45 min |
| `e2e` | 4 | 16 GiB | 60 min |
| `release-build` | 8 | 16 GiB | 90 min |

A job has to fit on one node after the guard. Add or replace profiles in the config:

```toml
[profiles.small-test]
cpu = 1
memory = "2GiB"
execution_timeout_seconds = 900
image = "rust"
```
