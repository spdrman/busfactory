#!/usr/bin/env bash
# #577 acceptance: the guided setup, from a host list to a pool that ran one job per node, on the lab.
# The two lab nodes are made bare (no Swarm, nothing installed) and reached over ssh like real hosts. A runner
# container on the lab network runs tests/lab_setup_577.rs, which probes them, plans, applies and verifies
# through the same PoolSetup the devq_setup_* MCP tools use.
# Needs the binaries in a Docker volume (DEVQ_LAB_OUT_VOLUME, directory lab-out: busfactory, devq-runner and the
# lab_setup_577 test binary, all linux arm64 built on bookworm). Needs DEVQ_LAB_PRIVILEGED_OK=1. Env: see lib.sh.
set -euo pipefail
cd "$(dirname "$0")"
export DEVQ_LAB_ID=${DEVQ_LAB_ID:-k11}
export DEVQ_LAB_TMPFS=0
export DEVQ_LAB_TTL=${DEVQ_LAB_TTL:-10800}
export DEVQ_LAB_CPUSET_A=${DEVQ_LAB_CPUSET_A:-0-1}
export DEVQ_LAB_CPUSET_B=${DEVQ_LAB_CPUSET_B:-2-5}
export DEVQ_LAB_PLATFORM=${DEVQ_LAB_PLATFORM:-linux/arm64}
. ./lib.sh
[ "${DEVQ_LAB_PRIVILEGED_OK:-}" = 1 ] || die "this starts privileged containers; set DEVQ_LAB_PRIVILEGED_OK=1 once the host's owner has agreed"
OUT_VOLUME=${DEVQ_LAB_OUT_VOLUME:?the Docker volume that holds lab-out}
BASE_IMAGE=${DEVQ_LAB_BASE_IMAGE:-debian:bookworm-slim}
RUNNER=bf-lab-$LAB_ID-setup
COORD_IMAGE=bf-lab-$LAB_ID-coordinator:1
root=../..
mkdir -p $root/docs/devq/data
log=$root/docs/devq/data/577-setup-$(date -u +%Y%m%dT%H%M%SZ).log
scratch=$(mktemp -d /tmp/bf-lab-$LAB_ID.XXXXXX)

! dk container inspect "$NODE_A" >/dev/null 2>&1 || die "a lab with id $LAB_ID is already up"
cleanup() {
  dk rm -f "$RUNNER" >/dev/null 2>&1 || true
  ./down.sh
  dk image rm "$COORD_IMAGE" >/dev/null 2>&1 || true
  if ! dk image inspect "$BASE_IMAGE" >/dev/null 2>&1; then :; elif [ "${BASE_PULLED:-0}" = 1 ]; then dk image rm "$BASE_IMAGE" >/dev/null 2>&1 || true; fi
  rm -rf "$scratch"
}

main() {
  [ "${DEVQ_LAB_KEEP:-}" = 1 ] || trap cleanup EXIT
  if ! dk image inspect "$BASE_IMAGE" >/dev/null 2>&1; then dk pull -q --platform "$PLATFORM" "$BASE_IMAGE" >/dev/null; BASE_PULLED=1; fi
  say "coordinator image from the busfactory binary in $OUT_VOLUME"
  mkdir "$scratch/coordinator"
  dk run --rm -v "$OUT_VOLUME:/o:ro" "$JOB_BASE" tar -C /o/lab-out -cf - busfactory | tar -xf - -C "$scratch/coordinator"
  printf 'FROM %s\nCOPY busfactory /usr/local/bin/busfactory\n' "$BASE_IMAGE" >"$scratch/coordinator/Dockerfile"
  dk build -q --platform "$PLATFORM" -t "$COORD_IMAGE" "$scratch/coordinator" >/dev/null

  ssh-keygen -q -t ed25519 -N '' -C devq-lab -f "$scratch/key"
  ./up.sh
  say "making the nodes bare: no Swarm, nothing set up"
  na swarm leave --force >/dev/null 2>&1 || true
  nb swarm leave --force >/dev/null 2>&1 || true
  for n in "$NODE_A" "$NODE_B"; do
    dk save "$JOB_BASE" | dk exec -i "$n" docker load >/dev/null
    dk exec "$n" docker tag "$JOB_BASE" alpine:latest
  done
  for img in "$REGISTRY_IMAGE" "$BASE_IMAGE" "$COORD_IMAGE"; do dk save "$img" | dk exec -i "$NODE_A" docker load >/dev/null; done
  pub=$(cat "$scratch/key.pub")
  for n in "$NODE_A" "$NODE_B"; do
    dk exec "$n" sh -c "apk add -q --no-cache openssh-server && ssh-keygen -A >/dev/null && sed -i 's/^root:!:/root:*:/' /etc/shadow && mkdir -p /root/.ssh && chmod 700 /root/.ssh && echo '$pub' >/root/.ssh/authorized_keys && chmod 600 /root/.ssh/authorized_keys && /usr/sbin/sshd"
  done
  say "nodes: $(na info --format '{{.ServerVersion}} swarm={{.Swarm.LocalNodeState}}' | tr -d '\r') and $(nb info --format '{{.ServerVersion}} swarm={{.Swarm.LocalNodeState}}' | tr -d '\r')"

  say "running the setup flow from a runner next to the nodes"
  dk exec "$NODE_A" tar -C /usr/local -cf - bin/docker libexec/docker \
    | dk run --rm -i --name "$RUNNER" --platform "$PLATFORM" --network "$NET" --memory 2g --memory-swap 2g --cpus 2 \
        -v "$OUT_VOLUME:/out:ro" \
        -e LAB_SSH_KEY="$(cat "$scratch/key")" -e LAB_DOCKERFILE="$(cat setup-577.Dockerfile)" \
        -e LAB_NODES="$NODE_A,$NODE_B" -e LAB_ADDRESS="$IP_A" -e LAB_WORK=/work -e LAB_BUILD_ROOT=/work/ctx \
        -e LAB_COORDINATOR_IMAGE="$COORD_IMAGE" -e LAB_REGISTRY_IMAGE="$REGISTRY_IMAGE" \
        rust:1.100.0-bookworm sh -c '
          set -e
          tar -xf - -C /usr/local
          mkdir -p /root/.ssh /work/ctx /work/client
          printf "%s\n" "$LAB_SSH_KEY" >/root/.ssh/id_ed25519
          chmod 600 /root/.ssh/id_ed25519
          printf "Host bf-lab-*\n  User root\n  StrictHostKeyChecking no\n  UserKnownHostsFile /dev/null\n  LogLevel ERROR\n" >/root/.ssh/config
          cp /out/lab-out/devq-runner /work/ctx/devq-runner
          printf "%s\n" "$LAB_DOCKERFILE" >/work/ctx/Dockerfile
          /out/lab-out/lab_setup_577 --ignored --nocapture --test-threads 1
        ' </dev/stdin 2>&1
  local left
  left=$(na service ls --format '{{.Name}}' | tr -d '\r' | grep -c '^devq-local-' || true)
  say "outer: $left job services left behind"
  say "outer: services"; na service ls
  say "outer: secrets"; na secret ls
  say "outer: coordinator log tail"; na logs --tail 15 devq-coordinator 2>&1 || true
  echo "OUTER PASSED"
}
main 2>&1 | tee "$log"
echo "transcript: $log"
grep -q "test result: ok. 1 passed" "$log" && grep -q "^OUTER PASSED" "$log"
