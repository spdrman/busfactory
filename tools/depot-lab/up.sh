#!/usr/bin/env bash
set -euo pipefail
hosts=${DEPOT_LAB_HOSTS:-$(dirname "$0")/hosts.toml}
if [ -z "${DEPOT_LAB_HOST:-}" ] && [ -f "$hosts" ]; then
  eval "$(busfactory depot lab-host --env --inventory "$hosts")" || die "no host in $hosts can take the lab right now"
fi
. "$(dirname "$0")/lib.sh"
[ "${DEPOT_LAB_PRIVILEGED_OK:-}" = 1 ] || die "this starts privileged containers; set DEPOT_LAB_PRIVILEGED_OK=1 once the host's owner has agreed"
for c in "$REG" "$BUS_A" "$BUS_B" "$BUS_A-hold" "$BUS_B-hold"; do
  ! dk container inspect "$c" >/dev/null 2>&1 || die "$c already exists; run down.sh with the same DEPOT_LAB_ID first"
done

touch "$PULLED"
DIND_A=$(local_image "$DIND_IMAGE" "$PLATFORM_A")
DIND_B=$(local_image "$DIND_IMAGE" "$PLATFORM_B")
REGISTRY_LOCAL=$(local_image "$REGISTRY_IMAGE" "$PLATFORM_A")
PASSENGER_LOCAL=$(local_image "$PASSENGER_BASE" "$PLATFORM_A")

dk network create --label depot.lab="$LAB_ID" --subnet "$SUBNET.0/24" "$NET" >/dev/null
dk run -d --rm --name "$REG" --label depot.lab="$LAB_ID" --platform "$PLATFORM_A" \
  --network "$NET" --ip "${REG_ADDR%:*}" --memory 256m --memory-swap 256m --cpus 0.5 "$REGISTRY_LOCAL" >/dev/null
arm_ttl "$REG"

bus() {
  local store=() platform=$6 image=$7 base
  if [ "$TMPFS" = 1 ]; then
    dk volume create --label depot.lab="$LAB_ID" --opt type=tmpfs --opt device=tmpfs --opt o=size="$TMPFS_SIZE" "$1-data" >/dev/null
    base=$(local_image "$PASSENGER_BASE" "$platform")
    dk run -d --rm --name "$1-hold" --label depot.lab="$LAB_ID" --platform "$platform" --network none \
      --memory 16m --memory-swap 16m --cpus 0.1 -v "$1-data:/hold" "$base" sleep "$TTL" >/dev/null
    store=(-v "$1-data:/var/lib/docker")
  fi
  dk run -d --rm --privileged --name "$1" --hostname "$1" --label depot.lab="$LAB_ID" --platform "$platform" \
    --network "$NET" --ip "$2" --cpuset-cpus "$3" --cpus "$4" --memory "$5" --memory-swap "$5" \
    -e DOCKER_TLS_CERTDIR= ${store[@]+"${store[@]}"} "$image" \
    dockerd --host=unix:///var/run/docker.sock --host=tcp://127.0.0.1:2375 --host=tcp://$2:2375 --insecure-registry="$REG_ADDR" >/dev/null
  arm_ttl "$1"
}
bus "$BUS_A" "$IP_A" "$CPUSET_A" 1.5 2g "$PLATFORM_A" "$DIND_A"
bus "$BUS_B" "$IP_B" "$CPUSET_B" 2.5 3584m "$PLATFORM_B" "$DIND_B"
wait_until 90 na info || die "manager dockerd did not come up (dk logs $BUS_A)"
wait_until 90 nb info || die "worker dockerd did not come up (dk logs $BUS_B)"

na swarm init --advertise-addr "$IP_A" >/dev/null
token=$(na swarm join-token -q worker)
nb swarm join --token "$token" "$IP_A:2377" >/dev/null
na node update --label-add depot.enabled=true --label-add depot.lab=a "$BUS_A" >/dev/null
na node update --label-add depot.enabled=true --label-add depot.lab=b "$BUS_B" >/dev/null

dk save "$PASSENGER_LOCAL" | dk exec -i "$BUS_A" docker load >/dev/null
na tag "$PASSENGER_LOCAL" "$REG_ADDR/depot-lab/passenger:1"
digest=$(na push "$REG_ADDR/depot-lab/passenger:1" | tr -d '\r' | sed -n 's/.*digest: \(sha256:[0-9a-f]*\).*/\1/p' | tail -1)
[ -n "$digest" ] || die "the registry did not report a digest for the passenger image"
echo "$REG_ADDR/depot-lab/passenger@$digest" >"$PASSENGER_IMAGE_FILE"
say "lab $LAB_ID is up: passenger image $(cat "$PASSENGER_IMAGE_FILE")"
na node ls
