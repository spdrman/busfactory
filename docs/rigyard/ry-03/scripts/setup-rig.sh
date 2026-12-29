#!/usr/bin/env bash
set -eu
. "$(dirname "$0")/lib.sh"
: "${RY03_HOST:?user@host of the spare machine, set by the operator and never committed}"
ry03_quiet_env
"$RY03_OFFRIG" version
"$RY03_OFFRIG" rig add "$RY03_RIG" --provider ssh --host "$RY03_HOST" ${RY03_SOCKET:+--socket "$RY03_SOCKET"} --idle-minutes 15
"$RY03_OFFRIG" rig doctor "$RY03_RIG"
