#!/usr/bin/env bash
# The coordinator-side targets of section 6.1 (#424). Runs inside a Rust container at the top of
# the tree, never against Docker or a Swarm. `build` compiles, `run` measures, so a queue turn is
# only held for the measuring:
#   tools/depot-measure.sh build
#   tools/depot-measure.sh run
set -euo pipefail
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-target}
build() {
  cargo build --release --locked -p busfactory
  cargo test --release --locked -p busfactory-depot --test measure_424 --no-run
}
if [ "${1:-run}" = build ]; then build; exit; fi

echo "MEASURE host: $(uname -m), $(nproc) CPUs visible, kernel $(uname -r), $(date -u +%Y-%m-%dT%H:%MZ)"
echo "MEASURE cgroup: cpu.max=$(cat /sys/fs/cgroup/cpu.max 2>/dev/null) memory.max=$(cat /sys/fs/cgroup/memory.max 2>/dev/null)"
cargo test --release --locked -p busfactory-depot --test measure_424 -- --ignored --nocapture 2>&1 | grep -E '^MEASURE|test result|panicked|^error'

# The real binary: its memory idle with 100 queued passengers, and while a large luggage goes up. There
# is no Docker here, so the passengers stay queued, which is the point.
bf=$(realpath "$CARGO_TARGET_DIR")/release/busfactory
work=$(mktemp -d /tmp/depot-measure.XXXXXX)
cd "$work"
export HOME=$work DOCKER_HOST=tcp://127.0.0.1:1
mkdir state src
printf '{"tokens":[{"principal":"op","token":"operator-token-012345","operator":true}]}' >tokens.json
chmod 600 tokens.json
printf operator-token-012345 >op.token
cat >op.toml <<EOF
[server]
state_dir = "$work/state"
tokens_file = "$work/tokens.json"
[client]
token_file = "$work/op.token"
[limits]
max_luggage = "2GiB"
[images.rust]
reference = "registry.local/depot@sha256:$(printf 'a%.0s' $(seq 64))"
EOF
op() { "$bf" depot --config "$work/op.toml" "$@"; }
"$bf" depot --config op.toml serve >serve.log 2>&1 &
serve=$!
trap 'kill $serve 2>/dev/null || true' EXIT
for _ in $(seq 100); do op list --json >/dev/null 2>&1 && break; sleep 0.2; done
mem() { awk -v k="$1:" '$1 == k { printf "%.1f", $2 / 1024 }' /proc/$serve/status; }
echo "MEASURE rss, serving with no passengers: $(mem VmRSS) MiB"
for i in $(seq 100); do op submit --cpu 1 --memory 128MiB --idempotency-key q$i -- true >/dev/null 2>&1; done
sleep 30
echo "MEASURE rss, idle with 100 queued passengers (30 s after the last submit): $(mem VmRSS) MiB, peak $(mem VmHWM) MiB"

git init -q src
head -c 512M /dev/urandom >src/blob
: >latency
( cd src && op submit --cpu 1 --memory 128MiB -- true >../big.id 2>../big.err ) &
upload=$!
started=$(date +%s.%N)
while kill -0 $upload 2>/dev/null; do
  curl -s -o /dev/null -w '%{time_total}\n' -H 'Authorization: Bearer operator-token-012345' http://127.0.0.1:8787/v1/passengers >>latency
  sleep 0.1
done
wait $upload || { cat big.err; exit 1; }
echo "MEASURE upload: 512 MiB of random bytes packed, sent and checked in $(awk -v a="$started" -v b="$(date +%s.%N)" 'BEGIN { printf "%.1f", b - a }') s; coordinator peak rss $(mem VmHWM) MiB, rss after $(mem VmRSS) MiB"
sort -n latency | awk '{ a[NR] = $1 * 1000 } END { i = int(NR * 0.95); if (i < 1) i = 1; printf "MEASURE list API during that submit: n=%d p95=%.2fms max=%.2fms\n", NR, a[i], a[NR] }'

kill -TERM $serve
wait $serve || true
t=$(date +%s.%N)
"$bf" depot --config op.toml serve >>serve.log 2>&1 &
serve=$!
for _ in $(seq 600); do [ "$(op list --limit 500 --json 2>/dev/null | grep -o '"principal":' | wc -l)" -eq 101 ] && break; sleep 0.05; done
echo "MEASURE binary restart to all 101 passengers listed: $(awk -v a="$t" -v b="$(date +%s.%N)" 'BEGIN { printf "%.2f", b - a }') s"
