#!/usr/bin/env bash
set -uo pipefail
. "$(dirname "$0")/lib.sh"
for c in "$NODE_B" "$NODE_A" "$REG"; do
  dk container inspect "$c" >/dev/null 2>&1 || continue
  dk unpause "$c" >/dev/null 2>&1 || true
  dk rm -f -v "$c" >/dev/null && say "removed $c"
done
for n in "$NODE_A" "$NODE_B"; do
  if dk container inspect "$n-hold" >/dev/null 2>&1; then dk rm -f "$n-hold" >/dev/null && say "removed $n-hold"; fi
  if dk volume inspect "$n-data" >/dev/null 2>&1; then dk volume rm "$n-data" >/dev/null && say "removed volume $n-data"; fi
done
if dk network inspect "$NET" >/dev/null 2>&1; then dk network rm "$NET" >/dev/null && say "removed $NET"; fi
if [ "${1:-}" = --images ] && [ -f "$PULLED" ]; then
  while read -r img; do if dk image rm "$img" >/dev/null 2>&1; then say "removed image $img"; fi; done <"$PULLED"
  rm -f "$PULLED"
fi
