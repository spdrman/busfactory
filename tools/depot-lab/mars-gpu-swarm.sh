#!/usr/bin/env bash
set -euo pipefail

DAEMON=${GPU_DAEMON_JSON:-/etc/docker/daemon.json}
TOML=${GPU_NVIDIA_TOML:-/etc/nvidia-container-runtime/config.toml}
PROBE_IMAGE=${GPU_PROBE_IMAGE:-192.168.0.10:5000/depot-rust:1}
SETTLE=${GPU_SETTLE_SECONDS:-10}
DEFAULT_RUNTIME=${GPU_DEFAULT_RUNTIME:-1}
phase="${1:-check}"

need_root() {
  [ "${GPU_NOT_ROOT_OK:-}" = 1 ] || [ "$(id -u)" -eq 0 ] || { echo "run with sudo: sudo bash $0 $phase"; exit 1; }
}

busy() {
  docker ps --filter label=depot.managed=true --format '{{.Names}}' | grep -c . || true
}

card_uuids() {
  nvidia-smi -L | sed -n 's/.*(UUID: \(GPU-[^)]*\)).*/\1/p'
}

check() {
  echo "== cards on the host"
  nvidia-smi -L
  echo "== $DAEMON"
  cat "$DAEMON"
  echo "== swarm-resource in $TOML"
  grep -n 'swarm-resource' "$TOML" || echo "no swarm-resource line"
  echo "== fleet passengers running here: $(busy)"
  [ -e "$DAEMON.before-gpu" ] && echo "backups exist: apply has been run" || echo "no backups: apply has not been run"
}

apply() {
  need_root
  if [ "$(busy)" != 0 ] && [ "${ALLOW_BUSY:-0}" != 1 ]; then
    echo "fleet passengers are still running here: drain the bus first (docker node update --availability drain <bus>), or set ALLOW_BUSY=1"
    exit 1
  fi
  if [ -e "$DAEMON.before-gpu" ] || grep -q bus-generic-resources "$DAEMON"; then
    echo "already applied: run rollback first if you want to apply again"
    exit 1
  fi
  uuids=$(card_uuids)
  [ -n "$uuids" ] || { echo "nvidia-smi -L lists no card, nothing to advertise"; exit 1; }
  cp -a "$DAEMON" "$DAEMON.before-gpu"
  cp -a "$TOML" "$TOML.before-gpu"
  CARDS="$uuids" DEFAULT_RUNTIME="$DEFAULT_RUNTIME" python3 - "$DAEMON" <<'PY'
import json, os, sys
path = sys.argv[1]
d = json.load(open(path))
d["bus-generic-resources"] = ["NVIDIA-GPU=" + u for u in os.environ["CARDS"].split()]
if os.environ["DEFAULT_RUNTIME"] == "1":
    d["default-runtime"] = "nvidia"
json.dump(d, open(path, "w"), indent=4)
open(path, "a").write("\n")
PY
  rewritten=$(mktemp)
  if grep -q '^#\?[[:space:]]*swarm-resource' "$TOML"; then
    sed 's|^#\{0,1\}[[:space:]]*swarm-resource.*|swarm-resource = "DOCKER_RESOURCE_NVIDIA-GPU"|' "$TOML" > "$rewritten"
  else
    { cat "$TOML"; echo 'swarm-resource = "DOCKER_RESOURCE_NVIDIA-GPU"'; } > "$rewritten"
  fi
  cat "$rewritten" > "$TOML"
  rm -f "$rewritten"
  systemctl restart docker
  sleep "$SETTLE"
  docker info --format 'default runtime={{.DefaultRuntime}}'
  docker run --rm --pull never --gpus all "$PROBE_IMAGE" nvidia-smi -L
  echo "applied. On the manager: docker node inspect <node> --format '{{json .Description.Resources.GenericResources}}'"
}

rollback() {
  need_root
  [ -e "$DAEMON.before-gpu" ] && [ -e "$TOML.before-gpu" ] || { echo "no backups next to the two files, nothing to roll back"; exit 1; }
  cp -a "$DAEMON.before-gpu" "$DAEMON"
  cp -a "$TOML.before-gpu" "$TOML"
  systemctl restart docker
  sleep "$SETTLE"
  docker info --format 'default runtime={{.DefaultRuntime}}'
  echo "rolled back. The .before-gpu copies are still next to the files."
}

case "$phase" in
  check) check ;;
  apply) apply ;;
  rollback) rollback ;;
  *) echo "usage: $0 check|apply|rollback"; exit 2 ;;
esac
