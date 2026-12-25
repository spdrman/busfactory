
LAB_ID=${DEPOT_LAB_ID:-spike}
read -r -a DOCKER <<<"${DEPOT_LAB_DOCKER:-docker}"
PLATFORM=${DEPOT_LAB_PLATFORM:-linux/amd64}
PLATFORM_A=${DEPOT_LAB_PLATFORM_A:-$PLATFORM}
PLATFORM_B=${DEPOT_LAB_PLATFORM_B:-$PLATFORM}
DIND_IMAGE=${DEPOT_LAB_DIND_IMAGE:-docker:29.10.1-dind}
REGISTRY_IMAGE=${DEPOT_LAB_REGISTRY_IMAGE:-registry:2}
PASSENGER_BASE=${DEPOT_LAB_PASSENGER_BASE:-alpine:3.20}
SUBNET=${DEPOT_LAB_SUBNET:-10.231.41}
TTL=${DEPOT_LAB_TTL:-5400}
TMPFS=${DEPOT_LAB_TMPFS:-1}
TMPFS_SIZE=${DEPOT_LAB_TMPFS_SIZE:-1g}
CPUSET_A=${DEPOT_LAB_CPUSET_A:-22-23}
CPUSET_B=${DEPOT_LAB_CPUSET_B:-24-27}

NET=bf-lab-$LAB_ID-net
REG=bf-lab-$LAB_ID-reg
BUS_A=bf-lab-$LAB_ID-a
BUS_B=bf-lab-$LAB_ID-b
REG_ADDR=$SUBNET.10:5000
IP_A=$SUBNET.11
IP_B=$SUBNET.12
PROBE_VOLUME=${DEPOT_LAB_PROBE_VOLUME:-bf-lab-probe}
PULLED=/tmp/bf-lab-$LAB_ID.pulled
PASSENGER_IMAGE_FILE=/tmp/bf-lab-$LAB_ID.image

dk() { "${DOCKER[@]}" "$@"; }
na() { dk exec "$BUS_A" docker "$@"; }
nb() { dk exec "$BUS_B" docker "$@"; }
say() { printf '%s %s\n' "$(date -u +%H:%M:%S)" "$*"; }
die() { echo "depot-lab: $*" >&2; exit 1; }
show() { say "\$ $*"; local rc=0; "$@" 2>&1 || rc=$?; [ $rc = 0 ] || say "(exit $rc)"; return 0; }

wait_until() {
  local end=$(( $(date +%s) + $1 )); shift
  until "$@" >/dev/null 2>&1; do
    [ "$(date +%s)" -lt "$end" ] || return 1
    sleep 1
  done
}

arm_ttl() { dk exec -d "$1" sh -c "sleep $TTL; kill 1"; }

arch_of() { printf '%s\n' "${1#*/}"; }

image_alias() { printf 'bf-lab-%s/%s:%s\n' "$LAB_ID" "$(printf '%s' "${1%%:*}" | tr / -)" "$(arch_of "$2")"; }

local_image() {
  local alias original=""
  alias=$(image_alias "$1" "$2")
  if dk image inspect "$alias" >/dev/null 2>&1; then
    printf '%s\n' "$alias"
    return 0
  fi
  if [ "$(dk image inspect --format '{{.Architecture}}' "$1" 2>/dev/null)" = "$(arch_of "$2")" ]; then
    dk tag "$1" "$alias"
    echo "$alias" >>"$PULLED"
    printf '%s\n' "$alias"
    return 0
  fi
  original=$(dk image inspect --format '{{.Id}}' "$1" 2>/dev/null || true)
  dk pull -q --platform "$2" "$1" >/dev/null || return 1
  dk tag "$1" "$alias"
  echo "$alias" >>"$PULLED"
  if [ -n "$original" ]; then dk tag "$original" "$1"; else echo "$1" >>"$PULLED"; fi
  printf '%s\n' "$alias"
}
