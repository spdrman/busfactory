# Shared bits for the devq Swarm lab (#410). Sourced, never run on its own.
# The lab is two privileged docker:dind nodes and a registry on one Docker daemon. Swarm only ever
# exists inside the nested daemons; the outer daemon is not touched beyond running these containers.
# Must work with bash 3.2 (macOS), so no associative arrays or mapfile.

LAB_ID=${DEVQ_LAB_ID:-spike}
read -r -a DOCKER <<<"${DEVQ_LAB_DOCKER:-docker}"   # e.g. "/path/to/wrapper d somehost"
PLATFORM=${DEVQ_LAB_PLATFORM:-linux/amd64}
DIND_IMAGE=${DEVQ_LAB_DIND_IMAGE:-docker:29.10.1-dind}
REGISTRY_IMAGE=${DEVQ_LAB_REGISTRY_IMAGE:-registry:2}
JOB_BASE=${DEVQ_LAB_JOB_BASE:-alpine:3.20}
SUBNET=${DEVQ_LAB_SUBNET:-10.231.41}               # a /24, first three octets
TTL=${DEVQ_LAB_TTL:-5400}                          # every lab container stops itself after this long
# Each node's /var/lib/docker is a tmpfs volume: raft and container creation fsync, and on a busy host disk
# that stalled the nodes for minutes. A tiny holder container keeps it mounted across a node restart.
# DEVQ_LAB_TMPFS=0 goes back to an ordinary anonymous volume.
TMPFS=${DEVQ_LAB_TMPFS:-1}
TMPFS_SIZE=${DEVQ_LAB_TMPFS_SIZE:-1g}
# Node A gets 2 CPUs and node B gets 4. The affinity mask is what Swarm sees as capacity; --cpus is the
# quota that keeps the pair within 4 CPUs of real time. Memory is not virtualised in dind (guards do that).
CPUSET_A=${DEVQ_LAB_CPUSET_A:-22-23}
CPUSET_B=${DEVQ_LAB_CPUSET_B:-24-27}

NET=bf-lab-$LAB_ID-net
REG=bf-lab-$LAB_ID-reg
NODE_A=bf-lab-$LAB_ID-a
NODE_B=bf-lab-$LAB_ID-b
REG_ADDR=$SUBNET.10:5000
IP_A=$SUBNET.11
IP_B=$SUBNET.12
PROBE_VOLUME=${DEVQ_LAB_PROBE_VOLUME:-bf-lab-probe}
PULLED=/tmp/bf-lab-$LAB_ID.pulled
JOB_IMAGE_FILE=/tmp/bf-lab-$LAB_ID.image

dk() { "${DOCKER[@]}" "$@"; }                       # outer daemon
na() { dk exec "$NODE_A" docker "$@"; }             # manager's nested daemon
nb() { dk exec "$NODE_B" docker "$@"; }             # worker's nested daemon
say() { printf '%s %s\n' "$(date -u +%H:%M:%S)" "$*"; }
die() { echo "devq-lab: $*" >&2; exit 1; }
# run and show a command, never fail the script on it: the exit status is part of what we record
show() { say "\$ $*"; local rc=0; "$@" 2>&1 || rc=$?; [ $rc = 0 ] || say "(exit $rc)"; return 0; }

# wait_until <seconds> <command...>
wait_until() {
  local end=$(( $(date +%s) + $1 )); shift
  until "$@" >/dev/null 2>&1; do
    [ "$(date +%s)" -lt "$end" ] || return 1
    sleep 1
  done
}

arm_ttl() { dk exec -d "$1" sh -c "sleep $TTL; kill 1"; }
