#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
OUT_VOLUME=${DEPOT_LAB_OUT_VOLUME:?the Docker volume that holds the test binary at /target}
TEST_BINARY=${DEPOT_LAB_TEST_BINARY:?path of the docker_node_580 test binary inside that volume}
DIND_IMAGE=${DEPOT_LAB_DIND_IMAGE:-docker:29.10.1-dind}
BASE_IMAGE=${DEPOT_LAB_BASE_IMAGE:-alpine:3.20}
RUNNER_IMAGE=${DEPOT_LAB_RUNNER_IMAGE:-rust:1.100.0-bookworm}
NAME=bf-lab-k14-dind
root=../..
mkdir -p $root/docs/depot/data
log=$root/docs/depot/data/580-cleanup-$(date -u +%Y%m%dT%H%M%SZ).log

cleanup() {
  docker rm -f "$NAME" >/dev/null 2>&1 || true
}
trap cleanup EXIT

main() {
  docker run -d --rm --privileged --name "$NAME" -e DOCKER_TLS_CERTDIR= "$DIND_IMAGE" >/dev/null
  until docker exec "$NAME" docker info >/dev/null 2>&1; do sleep 1; done
  echo "engine: $(docker exec "$NAME" docker info --format '{{.ServerVersion}} {{.Architecture}}')"
  docker save "$BASE_IMAGE" | docker exec -i "$NAME" docker load >/dev/null
  inner() { docker exec "$NAME" docker "$@"; }
  inner run --name mk1 "$BASE_IMAGE" sh -c 'echo one >/one'
  inner commit mk1 registry.local/depot-rust:old >/dev/null
  inner run --name mk2 "$BASE_IMAGE" sh -c 'echo two >/two'
  inner commit mk2 other/thing:1 >/dev/null
  inner run --name mk3 "$BASE_IMAGE" sh -c 'echo three >/three'
  inner commit mk3 registry.local/depot-rust:busy >/dev/null
  inner rm mk1 mk2 mk3 >/dev/null
  inner run -d --name busy registry.local/depot-rust:busy sleep 3600 >/dev/null
  inner run --name fleetpassenger --label com.docker.swarm.service.name=depot-lab-j1-1 -v /data "$BASE_IMAGE" sh -c 'head -c 100000 /dev/zero >/data/x'
  inner run --name fleet2 --label com.docker.swarm.service.name=depot-lab-j2-1 "$BASE_IMAGE" true
  inner run --name theirs -v /data "$BASE_IMAGE" sh -c 'head -c 100000 /dev/zero >/data/x'
  echo "before: containers $(inner ps -a --format '{{.Names}}' | sort | tr '\n' ' ') volumes $(inner volume ls -q | wc -l | tr -d ' ')"
  docker run --rm --network "container:$NAME" -e LAB_DOCKER_HOST=tcp://127.0.0.1:2375 -v "$OUT_VOLUME:/target:ro" "$RUNNER_IMAGE" "$TEST_BINARY" --ignored --nocapture
  echo "after: containers $(inner ps -a --format '{{.Names}}' | sort | tr '\n' ' ') volumes $(inner volume ls -q | wc -l | tr -d ' ')"
  inner ps -a --format '{{.Names}}' | grep -qx theirs
  ! inner ps -a --format '{{.Names}}' | grep -qx fleetpassenger
  [ "$(inner volume ls -q | wc -l | tr -d ' ')" = 1 ]
  echo "OUTER PASSED"
}
main 2>&1 | tee "$log"
echo "transcript: $log"
grep -q "test result: ok. 1 passed" "$log" && grep -q "^OUTER PASSED" "$log"
