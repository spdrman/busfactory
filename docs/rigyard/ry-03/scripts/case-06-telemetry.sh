#!/usr/bin/env bash
set -u
. "$(dirname "$0")/lib.sh"
mkdir -p "$RY03_OUT" "$RY03_WORK"
ry03_quiet_env
{
  "$RY03_OFFRIG" --version
  "$RY03_OFFRIG" telemetry status
} > "$RY03_OUT/telemetry-status.txt" 2>&1
printf 'peers allowed: %s\n' "${RY03_ALLOWED_PEERS:-unset}" > "$RY03_OUT/net-allowed.txt"
bash "$RY03_ROOT/scripts/watch-net.sh" "$RY03_OUT/net-samples.txt" &
watcher=$!
bash "$RY03_ROOT/scripts/case-01-destination.sh" > /dev/null
kill "$watcher"
wait "$watcher" 2>/dev/null
unexpected=$(grep -v -F -f <(printf '%s\n' ${RY03_ALLOWED_PEERS:-__none__}) "$RY03_OUT/net-samples.txt" | grep -c . || true)
ry03_result 06-telemetry RECORDED "sampled peers not in the allowed list: $unexpected (sampling is not a capture, see FINDINGS)"
