#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
[ "${DEVQ_LAB_PRIVILEGED_OK:-}" = 1 ] || { echo "devq-lab: this starts a privileged container; set DEVQ_LAB_PRIVILEGED_OK=1 once the host's owner has agreed" >&2; exit 1; }
ID=${DEVQ_LAB_ID:-c1k}
BUILD_IMAGE=${DEVQ_LAB_BUILD_IMAGE:-rust:1.99.1-bookworm}
DIND_IMAGE=${DEVQ_LAB_DIND_IMAGE:-docker:29.10.1-dind}
REGISTRY_IMAGE=${DEVQ_LAB_REGISTRY_IMAGE:-registry:2}
SLOTS=${DEVQ_LAB_SLOTS:-/Users/rom/workspace/xdg-mac-slots.sh}
SUBNET=${DEVQ_LAB_SUBNET:-10.231.97}
NET=bf-lab-$ID-net
REG=bf-lab-$ID-reg
NODE=bf-lab-$ID-node
RUNNER=bf-lab-$ID-runner
STORE=bf-lab-$ID-store
BIN=bf-lab-$ID-bin
CARGO=bf-lab-$ID-cargo
TARGET=bf-lab-$ID-target
JOB_IMAGE_TAG=bf-lab-$ID/job:1
REG_ADDR=$SUBNET.10:5000
NODE_IP=$SUBNET.11
root=../..
mkdir -p $root/docs/devq/data
log=$root/docs/devq/data/697-keep-lab-$(date -u +%Y%m%dT%H%M%SZ).log
ctx=$(mktemp -d "${TMPDIR:-/tmp}/bf-lab-$ID.XXXXXX")
say() { printf '%s %s\n' "$(date -u +%H:%M:%S)" "$*"; }
na() { docker exec "$NODE" docker "$@"; }

cleanup() {
  docker rm -f -v "$RUNNER" "$NODE" "$REG" >/dev/null 2>&1 || true
  docker network rm "$NET" >/dev/null 2>&1 || true
  docker volume rm -f "$STORE" "$BIN" "$CARGO" "$TARGET" >/dev/null 2>&1 || true
  docker image rm "$JOB_IMAGE_TAG" >/dev/null 2>&1 || true
  rm -f "$ctx/devq-runner" "$ctx/Dockerfile"
  rmdir "$ctx" 2>/dev/null || true
  say "lab $ID removed"
}

main() {
  trap cleanup EXIT
  say "build busfactory and devq-runner with $BUILD_IMAGE"
  COPYFILE_DISABLE=1 tar -cf - -C $root --exclude=.git --exclude=target --exclude=node_modules --exclude=desktop . \
    | "$SLOTS" sbuild -i --name "bf-lab-$ID-build" -v "$CARGO:/usr/local/cargo/registry" -v "$TARGET:/tmp/target" -v "$BIN:/out" \
        -e CARGO_TARGET_DIR=/tmp/target -e RUSTUP_TOOLCHAIN=1.99.1 -e CARGO_BUILD_JOBS=3 "$BUILD_IMAGE" \
        sh -c 'mkdir /tmp/src && cd /tmp/src && tar -xf - && cargo build --locked -p busfactory -p busfactory-devq-runner 2>&1 | tail -5 && cp /tmp/target/debug/busfactory /tmp/target/debug/devq-runner /out/'

  say "job image: $BUILD_IMAGE with devq-runner"
  docker run --rm -v "$BIN:/out:ro" -v "$ctx:/ctx" "$BUILD_IMAGE" cp /out/devq-runner /ctx/devq-runner
  cat >"$ctx/Dockerfile" <<EOF
FROM $BUILD_IMAGE
RUN groupadd --gid 10001 devq && useradd --uid 10001 --gid 10001 --create-home devq \
 && install -d -o devq -g devq /home/devq/.cargo /home/devq/.cargo/registry /home/devq/.cargo/git \
 && cp -a /usr/local/cargo/bin /home/devq/.cargo/bin && chown -R devq:devq /home/devq/.cargo \\
 && install -d -o devq -g devq /work
ENV CARGO_HOME=/home/devq/.cargo
ENV RUSTUP_TOOLCHAIN=1.99.1
ENV PATH=/home/devq/.cargo/bin:/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
COPY --chmod=755 devq-runner /usr/local/bin/devq-runner
USER 10001:10001
WORKDIR /home/devq
CMD ["/usr/local/bin/devq-runner"]
EOF
  docker build -q -t "$JOB_IMAGE_TAG" "$ctx" >/dev/null

  say "one node lab: registry, a Docker-in-Docker engine as swarm manager and worker"
  docker network create --subnet "$SUBNET.0/24" "$NET" >/dev/null
  docker run -d --rm --name "$REG" --network "$NET" --ip "${REG_ADDR%:*}" --memory 1g --memory-swap 1g --cpus 0.5 "$REGISTRY_IMAGE" >/dev/null
  docker volume create "$STORE" >/dev/null
  docker run -d --rm --privileged --name "$NODE" --hostname "$NODE" --network "$NET" --ip "$NODE_IP" --cpus 3 --memory 5g --memory-swap 5g \
    -e DOCKER_TLS_CERTDIR= -v "$STORE:/var/lib/docker" "$DIND_IMAGE" \
    dockerd --host=unix:///var/run/docker.sock --host=tcp://127.0.0.1:2375 --insecure-registry="$REG_ADDR" >/dev/null
  until docker exec "$NODE" docker info >/dev/null 2>&1; do sleep 1; done
  na swarm init --advertise-addr "$NODE_IP" >/dev/null
  na node update --label-add devq.enabled=true "$NODE" >/dev/null
  say "engine $(na version --format '{{.Server.Version}} {{.Server.Arch}}' | tr -d '\r'), node $NODE"
  docker save "$JOB_IMAGE_TAG" | docker exec -i "$NODE" docker load >/dev/null
  na tag "$JOB_IMAGE_TAG" "$REG_ADDR/devq-lab/job:697"
  na push -q "$REG_ADDR/devq-lab/job:697" >/dev/null
  ref=$(na image inspect --format '{{range .RepoDigests}}{{println .}}{{end}}' "$REG_ADDR/devq-lab/job:697" | tr -d '\r' | grep "^$REG_ADDR/" | head -1)
  say "job image $ref"
  na run --rm --entrypoint true "$ref"

  docker run --rm --name "$RUNNER" --network "container:$NODE" --memory 1g --memory-swap 1g --cpus 1 -v "$BIN:/out:ro" \
    -e DOCKER_HOST=tcp://127.0.0.1:2375 -e JOB_IMAGE="$ref" -e HOST_IP="$NODE_IP" -e NODE_NAME="$NODE" \
    "$BUILD_IMAGE" timeout 2400 bash -c "$(cat ./keep-697-inside.sh)" </dev/null 2>&1

  left=$(na volume ls -q | tr -d '\r' | grep -c '^devq-keep-' || true)
  [ "$left" = 0 ] || { echo "OUTER FAILED $left devq-keep volumes left on the engine"; return 1; }
  left=$(na service ls --format '{{.Name}}' | tr -d '\r' | grep -c '^devq-' || true)
  [ "$left" = 0 ] || { echo "OUTER FAILED $left devq services left on the engine"; return 1; }
  echo "OUTER PASSED the engine holds no devq-keep volume and no devq service"
  echo "OUTER engine volume list now: [$(na volume ls -q | tr -d '\r' | tr '\n' ' ')]"
  echo "OUTER known: a devq-work-<attempt> volume of a finished job can stay, because its removal was refused while the task was not yet confirmed stopped and the pending removal is only in the coordinator's memory (see #697)"
}
main 2>&1 | tee "$log"
echo "transcript: $log"
grep -q "^INSIDE PASSED" "$log" && grep -q "^OUTER PASSED" "$log"
