#!/bin/sh
set -u

want_card=no
[ "${1:-}" = "--card" ] && want_card=yes

if command -v nvidia-smi >/dev/null 2>&1; then
  nvidia-smi -L || echo "list-adapters: nvidia-smi failed" >&2
else
  echo "list-adapters: no nvidia-smi in this container" >&2
fi

adapters=$(vulkaninfo --summary 2>&1) || {
  echo "$adapters" >&2
  echo "list-adapters: vulkaninfo failed" >&2
  exit 1
}
echo "$adapters"

if [ "$want_card" = yes ]; then
  echo "$adapters" | grep -i "deviceName" | grep -qi "NVIDIA" || {
    echo "list-adapters: no NVIDIA Vulkan adapter, only: $(echo "$adapters" | grep -i deviceName | tr -s ' ' | tr '\n' ';')" >&2
    exit 1
  }
fi
