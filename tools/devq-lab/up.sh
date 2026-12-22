#!/usr/bin/env bash
# Start the disposable 2-node Swarm. It runs PRIVILEGED containers, so it refuses to start unless whoever
# runs it says that is allowed on the target host: DEVQ_LAB_PRIVILEGED_OK=1.
set -euo pipefail
hosts=${DEVQ_LAB_HOSTS:-$(dirname "$0")/hosts.toml}
if [ -z "${DEVQ_LAB_HOST:-}" ] && [ -f "$hosts" ]; then
  eval "$(busfactory --devq lab-host --env --inventory "$hosts")" || die "no host in $hosts can take the lab right now"
fi
. "$(dirname "$0")/lib.sh"
[ "${DEVQ_LAB_PRIVILEGED_OK:-}" = 1 ] || die "this starts privileged containers; set DEVQ_LAB_PRIVILEGED_OK=1 once the host's owner has agreed"
for c in "$REG" "$NODE_A" "$NODE_B" "$NODE_A-hold" "$NODE_B-hold"; do
  ! dk container inspect "$c" >/dev/null 2>&1 || die "$c already exists; run down.sh with the same DEVQ_LAB_ID first"
done

# remember which images were not there before, so down.sh --images removes only those
: >"$PULLED"
for img in "$DIND_IMAGE" "$REGISTRY_IMAGE" "$JOB_BASE"; do
  if ! dk image inspect "$img" >/dev/null 2>&1; then
    dk pull -q --platform "$PLATFORM" "$img"
    echo "$img" >>"$PULLED"
  fi
done

dk network create --label devq.lab="$LAB_ID" --subnet "$SUBNET.0/24" "$NET" >/dev/null
dk run -d --rm --name "$REG" --label devq.lab="$LAB_ID" --platform "$PLATFORM" \
  --network "$NET" --ip "${REG_ADDR%:*}" --memory 256m --memory-swap 256m --cpus 0.5 "$REGISTRY_IMAGE" >/dev/null
arm_ttl "$REG"

# No published ports and no host mounts. The nested API listens on the node's loopback only; the bollard
# probe reaches it by joining the manager's network namespace.
node() { # name ip cpuset cpus memory
  local store=()
  if [ "$TMPFS" = 1 ]; then
    dk volume create --label devq.lab="$LAB_ID" --opt type=tmpfs --opt device=tmpfs --opt o=size="$TMPFS_SIZE" "$1-data" >/dev/null
    dk run -d --rm --name "$1-hold" --label devq.lab="$LAB_ID" --platform "$PLATFORM" --network none \
      --memory 16m --memory-swap 16m --cpus 0.1 -v "$1-data:/hold" "$JOB_BASE" sleep "$TTL" >/dev/null
    store=(-v "$1-data:/var/lib/docker")
  fi
  dk run -d --rm --privileged --name "$1" --hostname "$1" --label devq.lab="$LAB_ID" --platform "$PLATFORM" \
    --network "$NET" --ip "$2" --cpuset-cpus "$3" --cpus "$4" --memory "$5" --memory-swap "$5" \
    -e DOCKER_TLS_CERTDIR= ${store[@]+"${store[@]}"} "$DIND_IMAGE" \
    dockerd --host=unix:///var/run/docker.sock --host=tcp://127.0.0.1:2375 --insecure-registry="$REG_ADDR" >/dev/null
  arm_ttl "$1"
}
node "$NODE_A" "$IP_A" "$CPUSET_A" 1.5 2g
node "$NODE_B" "$IP_B" "$CPUSET_B" 2.5 3584m
wait_until 90 na info || die "manager dockerd did not come up (dk logs $NODE_A)"
wait_until 90 nb info || die "worker dockerd did not come up (dk logs $NODE_B)"

na swarm init --advertise-addr "$IP_A" >/dev/null
token=$(na swarm join-token -q worker)
nb swarm join --token "$token" "$IP_A:2377" >/dev/null
na node update --label-add devq.enabled=true --label-add devq.lab=a "$NODE_A" >/dev/null
na node update --label-add devq.enabled=true --label-add devq.lab=b "$NODE_B" >/dev/null

# the job image goes through the lab registry so services can name it by digest
dk save "$JOB_BASE" | dk exec -i "$NODE_A" docker load >/dev/null
na tag "$JOB_BASE" "$REG_ADDR/devq-lab/job:1"
na push -q "$REG_ADDR/devq-lab/job:1" >/dev/null
na image inspect --format '{{index .RepoDigests 0}}' "$REG_ADDR/devq-lab/job:1" | tr -d '\r' >"$JOB_IMAGE_FILE"
say "lab $LAB_ID is up: job image $(cat "$JOB_IMAGE_FILE")"
na node ls
