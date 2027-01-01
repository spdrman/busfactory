# Setting up a depot fleet

depot is part of the `busfactory` command. There's no `depot` executable and no daemon to install beyond the coordinator, which is `busfactory depot serve`. [DRIVERS.md](DRIVERS.md) covers using it from scripts and drivers. For a two host setup with TLS, a service file and day to day running, see [DEPLOY.md](DEPLOY.md), [RUNBOOK.md](RUNBOOK.md) and [TROUBLESHOOTING.md](TROUBLESHOOTING.md).

`run` and `submit` send your source to the coordinator, and buses fetch it when the fleet runs runners (`server.bus_url`, see [RESULTS.md](RESULTS.md)). Without runners a passenger runs its command on the image alone.

## What you need

* Docker Engine 29 or later on every bus. Older engines can't turn a passenger's swap off, so depot won't place anything on them.
* A Swarm. The coordinator runs on (or points `DOCKER_HOST` at) a manager.
* A registry every bus can pull from. depot only runs images pinned by digest.
* x86_64 Linux buses. I haven't qualified arm64.

## Build

```sh
tools/depot-build.sh ~/bin
```

That builds a Linux binary inside a container. Copy it to the manager and to any machine that submits passengers.

## The Swarm

I never run these for you, they change your Docker daemons:

```sh
docker swarm init --advertise-addr <manager-ip>          # on the manager
docker swarm join --token <token> <manager-ip>:2377      # on each worker
docker node update --label-add depot.enabled=true <bus>  # on the manager, per bus that takes passengers
```

To keep some of a bus back for other work, reserve it with a guard service. What it reserves comes off the capacity depot offers:

```sh
docker service create --detach --name depot-guard-<bus> --label depot.guard=true \
  --constraint node.hostname==<node> --reserve-cpu 1 --reserve-memory 4g \
  alpine:3.20 sleep infinity
```

With `--detach` the command returns at once, also when the machine cannot pull the image (without it Docker waits for the service to settle with no limit). Look at `docker service ps depot-guard-<bus> --no-trunc` for the task's error, and remove the service with `docker service rm` before you try again with another image.

A guard from `alpine:3.20 sleep infinity` holds capacity but never reports load, so the pressure limits in OPERATIONS.md do not apply to its bus and `doctor --depot` fails for an eligible bus that has no fresh load report (setup and connect do not count that one, so a fleet with the placeholder guard still sets up and connects). To make the guard report, set `guard_image` in `setup.toml` to an image that has the `busfactory` binary and run `join` for the bus again: it updates the guard to run `busfactory depot probe --bus "$BUS_ID"`.

The guard reports with a token that can post a bus's load and do nothing else. A coordinator that made its own token file writes it to `<server.state_dir>/guard.token`. For a token file you wrote yourself, add an entry with `"load_only": true` (a token of at least 16 characters):

```json
{"principal": "guard", "token": "<random token>", "load_only": true}
```

`depot-setup` makes the secret and the two configs for you on the manager, each only when it is missing, before it creates a guard with an image, so for a fleet set up that way the commands below are only what it runs. If you set up by hand, create the secret and the two configs once, on the manager, before you run `join` with `guard_image`. The first command reads the token from that file, and the config file names the coordinator address the buses can reach:

```sh
docker secret create depot-guard-token <server.state_dir>/guard.token
docker config create depot-ca <path to the registry CA, the one in client.ca_file>
cat > guard-config.toml <<'EOF'
[client]
url = "https://<coordinator address>:<port>"
token_file = "/run/secrets/depot-guard-token"
ca_file = "/etc/depot/ca.pem"
EOF
docker config create depot-guard-config guard-config.toml
```

`join` mounts them as `/run/secrets/depot-guard-token`, `/etc/depot/ca.pem` and `/etc/depot/config.toml` and sets `DEPOT_CONFIG=/etc/depot/config.toml`.

One guard image is built per architecture, on a machine of that architecture or with `--platform`, and approved by digest the way a runner image is. The recipe builds and tags it, and only pushes when you ask:

```sh
tools/depot-guard-image.sh --push amd64 registry.example:5000
tools/depot-guard-image.sh --push arm64 registry.example:5000
```

`--push` prints the digest. Put each one in `setup.toml` (a bare tag is refused), and `guard_image` stays as the fallback for an architecture with no entry:

```toml
[guard_images]
amd64 = "registry.example:5000/depot-guard@sha256:<64 hex>"
arm64 = "registry.example:5000/depot-guard@sha256:<64 hex>"
```

To move a bus's running guard onto the image without a coordinator restart or a join, run this on the manager (the image defaults to the bus's architecture in `setup.toml` next to the config, or pass `--image`):

```sh
busfactory depot guard update <bus>
```

The command reads the service with `docker service inspect` and then makes one `docker service update` with the image and only the secret and configs the guard is missing (a guard that has them all gets none), so a refused update changes nothing and its error is printed, and the guard keeps its reservations, mounts, user and labels. It then waits up to two minutes for the new guard and says when it runs, or ends with the failed task's error. On a paused or drained bus it returns at once and says so, because the guard only starts when the bus is resumed; a guard whose task stays Pending on an active bus (no free CPU, say) is waited for and the command fails with the task's error, and a bus that is down fails with that reason. Updating to the image the guard already runs changes nothing and ends as soon as its task is running. Running it again heals a guard an earlier version of the command left without its token or config. If the guard has `depot-guard-token`, `depot-guard-config` or `depot-ca` at another path than `/etc/depot` expects, it stops before changing anything and says which one, and you change that by hand.

`<bus>` can be the Swarm hostname (`MARS`, as `buses` and `doctor` print it) or the name the bus has in `setup.toml`: the command looks for the `depot-guard-<bus>` service in any letter case, and stops with a message when the bus has none.

For a bus with a card, add `--gpu-image <image with nvidia-smi on the bus> --gpu-expect <n>` and the guard also runs the card probe from GPU.md on each report. That gives the guard root and the engine socket (`/var/run/docker.sock`), which it uses through the Docker API to start the throw-away `nvidia-smi -L` container, so give it only to a bus you already trust with that, and never to a guard on a manager bus: the socket there is control of the whole swarm. `join` for the bus again makes the guard without them, so repeat the update after a join. Run by hand, `doctor --depot` fails for an eligible bus that sent no load report in the last minute, and names this command.
## An image

Push it to your registry and take the digest:

```sh
docker push registry.example:5000/depot-rust:1
docker image inspect --format '{{index .RepoDigests 0}}' registry.example:5000/depot-rust:1
```

## Config

The file is `--config`, else `$DEPOT_CONFIG`, else `~/.config/depot/config.toml`. On the manager:

```toml
[fleet]
name = "local"

[server]
listen = "127.0.0.1:8787"
state_dir = "/var/lib/depot"

[client]
url = "http://127.0.0.1:8787"
token_file = "/var/lib/depot/client.token"

[images.rust]
reference = "registry.example:5000/depot-rust@sha256:<digest>"
```

On first start the coordinator makes `tokens.json` and `client.token` in the state directory, readable by its account only. That token is an operator: it sees every passenger.

For more than one client, write your own token file (mode 600), name it with `server.tokens_file`, and give each client its own token:

```json
{"tokens": [
  {"principal": "alice", "token": "<at least 16 random characters>"},
  {"principal": "ops", "token": "<another one>", "operator": true}
]}
```

A client without `operator` sees and cancels only its own passengers.

To take clients from other machines, listen on a real address and add `server.tls_cert` and `server.tls_key`. The coordinator refuses to listen off loopback without them. Clients then use an `https://` URL, plus `client.ca_file` if the certificate is your own.

### Drivers

Every bus runs its jobs through a driver. `[fleet] driver` is the one a bus gets when nothing else is said, and it is `swarm` when the key is left out, so a config without it reads as it always did. `[buses.<name>] driver` gives one bus another driver:

```toml
[fleet]
driver = "swarm"

[buses.MARS]
driver = "offrig"
```

A driver name this build has no driver for is a config error when the coordinator starts, and the message names the cargo feature it needs (`driver-offrig` for `offrig`). The only driver in this build is `swarm`. One bus has one driver at a time, and a driver only shows the buses the config gives it, so a Swarm node that the config hands to another driver is not a Swarm bus any more.

Every bus carries a derived label `driver:<name>`. `--require driver:swarm` and a profile's `requires = ["driver:swarm"]` pick by it. It is matched, not stored: `depot buses --json` shows the same `labels` as before and its `driver` field.

The queue is one queue over all drivers, and `depot buses` and `depot status` show one merged list. If a driver does not answer, only its buses are held back (they show as unknown, with the driver and why) and the queue reason of a job that needs that driver names it. Jobs on the other drivers keep starting. Jobs already running on the unreachable driver are left alone until it answers again.

`depot reload` applies a changed `buses.<name>.driver` only when no trip is outstanding on that bus. Otherwise it is refused with the trip ids: drain the bus, wait, change the driver, check the bus in. `fleet.driver`, and a driver the coordinator was not started with, need `depot restart`.

The coordinator keeps a driver generation in the journal's `meta` table (`driver_generation`), one higher on every start. No table or column is new, the journal stays at version 100.

#### Going back

`driver` is the first config key an older build refuses (`unknown field`). To go back: take every `driver` line out of the config, `[fleet]` and `[buses.*]`, then start the previous build. The journal needs nothing, an older build ignores the `driver_generation` row. Running jobs on Swarm carry on and the older build adopts them by name.

## Run it

```sh
busfactory depot serve
```

It stays in the foreground, so put it under your service manager of choice. Passengers live in the state directory and survive restarts. Containers already running carry on while it's away.

Then check the setup:

```sh
busfactory doctor --depot
```

It reports the coordinator, the manager, each bus (and why it takes no passengers, if it doesn't) and whether every approved image is in its registry. The bus reasons and the registry check need to run on the manager. Add `--json` for scripts: `busfactory --json doctor --depot`.

### Finding the coordinator

A client takes the address from `DEPOT_COORDINATOR_URL` when it is set, else from `client.url`; `doctor --depot` says which one it used. Set `server.public_url` on the coordinator (https, or loopback) and it publishes that address, with its fleet name and nothing else, at `GET /.well-known/depot`. No token is needed to read it and none is ever in it. When the coordinator a client reaches publishes a different address than the one the client used, doctor warns and names the new one. A client follows that address by itself, once, and says so on stderr, but only when the new address answers over TLS with a certificate from the CA in `client.ca_file` and accepts your token. Otherwise it stays where it was. Make the move stick with `busfactory depot config set client.url <address>` (it also writes `client.token_file` and `client.ca_file`, and rewrites the file without its comments). The guard services (`depot-guard-*`) may carry the address as a label, `--label depot.coordinator=<address>`, so `docker service inspect` on any bus shows where the coordinator is; the client does not read it.

A `busfactory mcp` started without `--depot` has no depot tools; its instructions and the refusal of a `depot_*` call say to start it as `busfactory mcp --depot`.

## Use it

```sh
busfactory depot run --profile unit-test -- cargo test
passenger=$(busfactory depot submit --profile unit-test -- cargo --version)
busfactory depot passengers
busfactory depot status "$passenger" --json
busfactory depot wait "$passenger" --timeout 30m
busfactory depot cancel "$passenger"
busfactory depot buses
```

The command runs without a shell. Ask for one with `-- sh -lc '...'`.

### What gets sent

Run `submit` inside a git worktree and that whole worktree goes, as it is on disk: uncommitted edits and new files included, `.git`, ignored files and anything that looks like a secret left out. It tells you on stderr what the patterns removed, but patterns are no guarantee, so don't count on them. `--workspace DIR` sends another directory (`--no-git` packs a plain one without asking git). A tracked `.npmrc` goes along only when it is clearly free of credentials: blank lines, `[sections]`, comments and `key=value` lines where the value is a `${VAR}` reference or `true`/`false`, or where neither the key nor the value looks like a credential (token, auth, password, secret, key, an `@`, or a prefix such as `npm_`, `ghp_`, `github_pat_`, `glpat-`). Anything else, a line it cannot read included, leaves the whole file out, and a `client.exclude` line for `.npmrc` always wins. `client.no_git` in a config shared with an older client makes that client refuse the config (unknown key), so set it per submit with `--no-git` there. Outside a worktree, and without `--workspace`, nothing is sent.

By default only the current worktree may be sent. To allow other directories, or to leave more out:

```toml
[client]
workspace_roots = ["/home/me/src"]   # replaces the default
exclude = ["notes/", "!testdata/fixture.pem"]   # gitignore lines, after the built-in ones
```

`limits.max_luggage` (default 1GiB) caps the size, counted as the sum of the file sizes before compression. Both sides check it, and a refusal names the limit, its value and the size and file count that went over. Before it uploads, the client prints how many files and bytes it packed. Ignored directories such as `node_modules`, build output and `test-results` are not sent; one the repository does not ignore can be left out with `client.exclude`. A JavaScript monorepo with its dependencies ignored is usually tens of megabytes; one that tracks generated output can reach hundreds, which is when to raise `limits.max_luggage` on the coordinator and add `exclude` lines. A `quota_exceeded` on upload means all `limits.max_concurrent_staging` slots were busy for a minute, not that the luggage was too big. Before it sends the body the client asks the coordinator with an empty request whether a slot is free or the luggage is already there, so clients started together do not send a big body just to be turned away, and luggage the coordinator already has is not sent again. A coordinator reads and drops at most a few refused bodies at a time, for at most 30 seconds each; past that it closes the connection as before and the client asks again. An older coordinator answers that request too, and the client then falls back to asking again after a broken send, so an old coordinator with busy slots also ends in `quota_exceeded` with the limit, and only a real network failure ends in `coordinator_unavailable`.

With `--json`, stdout holds the answer and nothing else. Diagnostics and errors go to stderr, errors as one JSON object. Nothing ever prompts.

Ctrl-C on `wait` only detaches: the passenger keeps going, and you can wait on it again. If the coordinator restarts while you wait, `wait` reconnects for up to a minute.

If `submit` loses the connection, it prints the `--idempotency-key` to repeat so you don't end up with two passengers.

## Exit codes

`wait` passes on the command's own exit code. Otherwise:

| Code | Meaning |
|---|---|
| 0 | succeeded (or the action worked) |
| 2 | the command line didn't parse |
| 130 | you interrupted a `wait`, the passenger goes on |
| 201 | bad request or config |
| 202 | coordinator unreachable, or it refused your token |
| 203 | cancelled |
| 204 | the passenger hit its queue or execution timeout |
| 205 | infrastructure failure (also: `doctor` found a problem) |
| 206 | no bus could ever hold the passenger |
| 207 | outcome unknown |
| 208 | not built yet |
| 209 | `wait --timeout` ran out, the passenger goes on |

A command can exit with any of these numbers itself, so scripts should read `outcome`, `command_exit_code` and `error_code` from the JSON.
