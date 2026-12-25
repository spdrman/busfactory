#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
export DEPOT_LAB_ID=${DEPOT_LAB_ID:-k11}
export DEPOT_LAB_TMPFS=0
export DEPOT_LAB_TTL=${DEPOT_LAB_TTL:-10800}
export DEPOT_LAB_CPUSET_A=${DEPOT_LAB_CPUSET_A:-0-1}
export DEPOT_LAB_CPUSET_B=${DEPOT_LAB_CPUSET_B:-2-5}
export DEPOT_LAB_PLATFORM=${DEPOT_LAB_PLATFORM:-linux/arm64}
. ./lib.sh
[ "${DEPOT_LAB_PRIVILEGED_OK:-}" = 1 ] || die "this starts privileged containers; set DEPOT_LAB_PRIVILEGED_OK=1 once the host's owner has agreed"
OUT_VOLUME=${DEPOT_LAB_OUT_VOLUME:?the Docker volume that holds lab-out}
BASE_IMAGE=${DEPOT_LAB_BASE_IMAGE:-debian:bookworm-slim}
RUNNER=bf-lab-$LAB_ID-setup
COORD_IMAGE=bf-lab-$LAB_ID-coordinator:1
ARCH_A=$(arch_of "$PLATFORM_A")
ARCH_B=$(arch_of "$PLATFORM_B")
root=../..
mkdir -p $root/docs/depot/data
log=$root/docs/depot/data/577-setup-$ARCH_A-$ARCH_B-$(date -u +%Y%m%dT%H%M%SZ).log
scratch=$(mktemp -d /tmp/bf-lab-$LAB_ID.XXXXXX)

! dk container inspect "$BUS_A" >/dev/null 2>&1 || die "a lab with id $LAB_ID is already up"
cleanup() {
  dk rm -f "$RUNNER" >/dev/null 2>&1 || true
  ./down.sh --images
  dk image rm "$COORD_IMAGE" >/dev/null 2>&1 || true
  rm -rf "$scratch"
}

load_into() {
  local bus=$1 platform=$2 image=$3 ref
  ref=$(local_image "$image" "$platform")
  dk save "$ref" | dk exec -i "$bus" docker load >/dev/null
  dk exec "$bus" docker tag "$ref" "$image"
}

main() {
  [ "${DEPOT_LAB_KEEP:-}" = 1 ] || trap cleanup EXIT
  : >"$PULLED"
  passenger_a=$(local_image "$PASSENGER_BASE" "$PLATFORM_A")
  base_a=$(local_image "$BASE_IMAGE" "$PLATFORM_A")
  say "coordinator image from the busfactory binary in $OUT_VOLUME ($ARCH_A)"
  mkdir "$scratch/coordinator"
  dk run --rm -v "$OUT_VOLUME:/o:ro" "$passenger_a" tar -C /o/lab-out -cf - busfactory | tar -xf - -C "$scratch/coordinator"
  printf 'FROM %s\nCOPY busfactory /usr/local/bin/busfactory\n' "$base_a" >"$scratch/coordinator/Dockerfile"
  dk build -q --platform "$PLATFORM_A" -t "$COORD_IMAGE" "$scratch/coordinator" >/dev/null

  ssh-keygen -q -t ed25519 -N '' -C depot-lab -f "$scratch/key"
  ./up.sh
  say "making the buses bare: no Swarm, nothing set up"
  na swarm leave --force >/dev/null 2>&1 || true
  nb swarm leave --force >/dev/null 2>&1 || true
  load_into "$BUS_A" "$PLATFORM_A" "$PASSENGER_BASE"
  load_into "$BUS_B" "$PLATFORM_B" "$PASSENGER_BASE"
  dk exec "$BUS_A" docker tag "$PASSENGER_BASE" alpine:latest
  dk exec "$BUS_B" docker tag "$PASSENGER_BASE" alpine:latest
  load_into "$BUS_A" "$PLATFORM_A" "$REGISTRY_IMAGE"
  load_into "$BUS_A" "$PLATFORM_A" "$BASE_IMAGE"
  load_into "$BUS_B" "$PLATFORM_B" "$BASE_IMAGE"
  dk save "$COORD_IMAGE" | dk exec -i "$BUS_A" docker load >/dev/null
  pub=$(cat "$scratch/key.pub")
  for n in "$BUS_A" "$BUS_B"; do
    dk exec "$n" sh -c "apk add -q --no-cache dropbear && sed -i 's/^root:!:/root:*:/' /etc/shadow && mkdir -p /root/.ssh && chmod 700 /root/.ssh && echo '$pub' >/root/.ssh/authorized_keys && chmod 600 /root/.ssh/authorized_keys && ln -sf /usr/local/bin/docker /usr/bin/docker && dropbear -R"
  done
  say "nodes: $(na info --format '{{.ServerVersion}} {{.Architecture}} swarm={{.Swarm.LocalNodeState}}' | tr -d '\r') and $(nb info --format '{{.ServerVersion}} {{.Architecture}} swarm={{.Swarm.LocalNodeState}}' | tr -d '\r')"

  say "running the setup flow from a runner next to the buses"
  dk exec "$BUS_A" tar -C /usr/local -cf - bin/docker libexec/docker \
    | dk run --rm -i --name "$RUNNER" --platform "$PLATFORM_A" --network "$NET" --memory 2g --memory-swap 2g --cpus 2 \
        -v "$OUT_VOLUME:/out:ro" \
        -e LAB_SSH_KEY="$(cat "$scratch/key")" -e LAB_DOCKERFILE="$(cat setup-577.Dockerfile)" \
        -e LAB_BUSES="$BUS_A,$BUS_B" -e LAB_ARCHES="$ARCH_A,$ARCH_B" -e LAB_ADDRESS="$IP_A" -e LAB_WORK=/work -e LAB_BUILD_ROOT=/work/ctx \
        -e LAB_COORDINATOR_IMAGE="$COORD_IMAGE" -e LAB_REGISTRY_IMAGE="$REGISTRY_IMAGE" \
        rust:1.100.0-bookworm sh -c '
          set -e
          tar -xf - -C /usr/local
          mkdir -p /root/.ssh /work/ctx /work/client
          printf "%s\n" "$LAB_SSH_KEY" >/root/.ssh/id_ed25519
          chmod 600 /root/.ssh/id_ed25519
          printf "Host bf-lab-*\n  User root\n  StrictHostKeyChecking no\n  UserKnownHostsFile /dev/null\n  LogLevel ERROR\n" >/root/.ssh/config
          for arch in $(echo "$LAB_ARCHES" | tr , " " | tr " " "\n" | sort -u); do
            cp /out/lab-out/depot-runner-$arch /work/ctx/depot-runner-$arch
            printf "%s\n" "$LAB_DOCKERFILE" | sed "s/@ARCH@/$arch/" >/work/ctx/Dockerfile.$arch
          done
          /out/lab-out/lab_setup_577 --ignored --nocapture --test-threads 1
        ' </dev/stdin 2>&1
  local left
  left=$(na service ls --format '{{.Name}}' | tr -d '\r' | grep -c '^depot-local-' || true)
  say "outer: $left passenger services left behind"
  say "outer: services"; na service ls
  say "outer: buses"; na node ls
  say "outer: secrets"; na secret ls
  say "outer: coordinator log tail"; na logs --tail 15 depot-coordinator 2>&1 || true
  echo "OUTER PASSED"
}
main 2>&1 | tee "$log"
echo "transcript: $log"
grep -q "test result: ok. 1 passed" "$log" && grep -q "^OUTER PASSED" "$log"
