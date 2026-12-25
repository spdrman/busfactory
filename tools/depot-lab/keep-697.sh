#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
[ "${DEPOT_LAB_PRIVILEGED_OK:-}" = 1 ] || { echo "depot-lab: this starts a privileged container; set DEPOT_LAB_PRIVILEGED_OK=1 once the host's owner has agreed" >&2; exit 1; }
ID=${DEPOT_LAB_ID:-c1k}
BUILD_IMAGE=${DEPOT_LAB_BUILD_IMAGE:-rust:1.99.1-bookworm}
DIND_IMAGE=${DEPOT_LAB_DIND_IMAGE:-docker:29.10.1-dind}
REGISTRY_IMAGE=${DEPOT_LAB_REGISTRY_IMAGE:-registry:2}
SLOTS=${DEPOT_LAB_SLOTS:-/Users/rom/workspace/xdg-mac-slots.sh}
SUBNET=${DEPOT_LAB_SUBNET:-10.231.97}
NET=bf-lab-$ID-net
REG=bf-lab-$ID-reg
BUS=bf-lab-$ID-bus
RUNNER=bf-lab-$ID-runner
STORE=bf-lab-$ID-store
BIN=bf-lab-$ID-bin
CARGO=bf-lab-$ID-cargo
TARGET=bf-lab-$ID-target
PASSENGER_IMAGE_TAG=bf-lab-$ID/passenger:1
REG_ADDR=$SUBNET.10:5000
BUS_IP=$SUBNET.11
root=../..
mkdir -p $root/docs/depot/data
log=$root/docs/depot/data/697-keep-lab-$(date -u +%Y%m%dT%H%M%SZ).log
ctx=$(mktemp -d "${TMPDIR:-/tmp}/bf-lab-$ID.XXXXXX")
say() { printf '%s %s\n' "$(date -u +%H:%M:%S)" "$*"; }
na() { docker exec "$BUS" docker "$@"; }

cleanup() {
  docker rm -f -v "$RUNNER" "$BUS" "$REG" >/dev/null 2>&1 || true
  docker network rm "$NET" >/dev/null 2>&1 || true
  docker volume rm -f "$STORE" "$BIN" "$CARGO" "$TARGET" >/dev/null 2>&1 || true
  docker image rm "$PASSENGER_IMAGE_TAG" >/dev/null 2>&1 || true
  rm -f "$ctx/depot-runner" "$ctx/Dockerfile"
  rmdir "$ctx" 2>/dev/null || true
  say "lab $ID removed"
}

main() {
  trap cleanup EXIT
  say "build busfactory and depot-runner with $BUILD_IMAGE"
  COPYFILE_DISABLE=1 tar -cf - -C $root --exclude=.git --exclude=target --exclude=node_modules --exclude=desktop . \
    | "$SLOTS" sbuild -i --name "bf-lab-$ID-build" -v "$CARGO:/usr/local/cargo/registry" -v "$TARGET:/tmp/target" -v "$BIN:/out" \
        -e CARGO_TARGET_DIR=/tmp/target -e RUSTUP_TOOLCHAIN=1.99.1 -e CARGO_BUILD_JOBS=3 "$BUILD_IMAGE" \
        sh -c 'mkdir /tmp/src && cd /tmp/src && tar -xf - && cargo build --locked -p busfactory -p busfactory-depot-runner 2>&1 | tail -5 && cp /tmp/target/debug/busfactory /tmp/target/debug/depot-runner /out/'

  say "passenger image: $BUILD_IMAGE with depot-runner"
  docker run --rm -v "$BIN:/out:ro" -v "$ctx:/ctx" "$BUILD_IMAGE" cp /out/depot-runner /ctx/depot-runner
  cat >"$ctx/Dockerfile" <<EOF
FROM $BUILD_IMAGE
RUN groupadd --gid 10001 depot && useradd --uid 10001 --gid 10001 --create-home depot \
 && install -d -o depot -g depot /home/depot/.cargo /home/depot/.cargo/registry /home/depot/.cargo/git \
 && cp -a /usr/local/cargo/bin /home/depot/.cargo/bin && chown -R depot:depot /home/depot/.cargo \\
 && install -d -o depot -g depot /work
ENV CARGO_HOME=/home/depot/.cargo
ENV RUSTUP_TOOLCHAIN=1.99.1
ENV PATH=/home/depot/.cargo/bin:/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
COPY --chmod=755 depot-runner /usr/local/bin/depot-runner
USER 10001:10001
WORKDIR /home/depot
CMD ["/usr/local/bin/depot-runner"]
EOF
  docker build -q -t "$PASSENGER_IMAGE_TAG" "$ctx" >/dev/null

  say "one bus lab: registry, a Docker-in-Docker engine as swarm manager and worker"
  docker network create --subnet "$SUBNET.0/24" "$NET" >/dev/null
  docker run -d --rm --name "$REG" --network "$NET" --ip "${REG_ADDR%:*}" --memory 1g --memory-swap 1g --cpus 0.5 "$REGISTRY_IMAGE" >/dev/null
  docker volume create "$STORE" >/dev/null
  docker run -d --rm --privileged --name "$BUS" --hostname "$BUS" --network "$NET" --ip "$BUS_IP" --cpus 3 --memory 5g --memory-swap 5g \
    -e DOCKER_TLS_CERTDIR= -v "$STORE:/var/lib/docker" "$DIND_IMAGE" \
    dockerd --host=unix:///var/run/docker.sock --host=tcp://127.0.0.1:2375 --insecure-registry="$REG_ADDR" >/dev/null
  until docker exec "$BUS" docker info >/dev/null 2>&1; do sleep 1; done
  na swarm init --advertise-addr "$BUS_IP" >/dev/null
  na node update --label-add depot.enabled=true "$BUS" >/dev/null
  say "engine $(na version --format '{{.Server.Version}} {{.Server.Arch}}' | tr -d '\r'), bus $BUS"
  docker save "$PASSENGER_IMAGE_TAG" | docker exec -i "$BUS" docker load >/dev/null
  na tag "$PASSENGER_IMAGE_TAG" "$REG_ADDR/depot-lab/passenger:697"
  na push -q "$REG_ADDR/depot-lab/passenger:697" >/dev/null
  ref=$(na image inspect --format '{{range .RepoDigests}}{{println .}}{{end}}' "$REG_ADDR/depot-lab/passenger:697" | tr -d '\r' | grep "^$REG_ADDR/" | head -1)
  say "passenger image $ref"
  na run --rm --entrypoint true "$ref"

  docker run --rm --name "$RUNNER" --network "container:$BUS" --memory 1g --memory-swap 1g --cpus 1 -v "$BIN:/out:ro" \
    -e DOCKER_HOST=tcp://127.0.0.1:2375 -e PASSENGER_IMAGE="$ref" -e HOST_IP="$BUS_IP" -e BUS_NAME="$BUS" \
    "$BUILD_IMAGE" timeout 2400 bash -c "$(cat ./keep-697-inside.sh)" </dev/null 2>&1

  left=$(na volume ls -q | tr -d '\r' | grep -c '^depot-keep-' || true)
  [ "$left" = 0 ] || { echo "OUTER FAILED $left depot-keep volumes left on the engine"; return 1; }
  left=$(na volume ls -q | tr -d '\r' | grep -c '^depot-work-' || true)
  [ "$left" = 0 ] || { echo "OUTER FAILED $left depot-work volumes left on the engine"; return 1; }
  left=$(na service ls --format '{{.Name}}' | tr -d '\r' | grep -c '^depot-' || true)
  [ "$left" = 0 ] || { echo "OUTER FAILED $left depot services left on the engine"; return 1; }
  echo "OUTER PASSED the engine holds no depot-keep volume, no depot-work volume and no depot service"
  echo "OUTER engine volume list now: [$(na volume ls -q | tr -d '\r' | tr '\n' ' ')]"
}
main 2>&1 | tee "$log"
echo "transcript: $log"
grep -q "^INSIDE PASSED" "$log" && grep -q "^OUTER PASSED" "$log"
