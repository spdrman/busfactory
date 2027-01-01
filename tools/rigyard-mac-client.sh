#!/usr/bin/env bash
set -euo pipefail
out=${1:?usage: tools/rigyard-mac-client.sh OUT_DIR}
if ! command -v codesign >/dev/null 2>&1; then
  echo "rigyard-mac-client: this builds on macOS only (codesign was not found)" >&2
  exit 2
fi
case $out in /*) ;; *) out=$PWD/$out ;; esac
cd "$(dirname "$0")/.."
free_mib=${RIGYARD_MAC_FREE_MIB:-$(vm_stat | awk '/page size of/ {size = $8} /^Pages (free|inactive|speculative):/ {pages += $NF} END {printf "%d", pages * size / 1048576}')}
free_cpus=${RIGYARD_MAC_FREE_CPUS:-$(/usr/bin/top -l 2 -n 0 -s 1 | awk '/CPU usage/ {for (i = 1; i <= NF; i++) if ($i == "idle") idle = $(i - 1) + 0} END {print idle}' | awk -v cpus="$(sysctl -n hw.ncpu)" '{printf "%.2f", $1 * cpus / 100}')}
if ! awk -v mib="$free_mib" -v cpus="$free_cpus" 'BEGIN {exit !(mib + 0 >= 4096 + 2048 && cpus + 0 >= 1 + 2)}'; then
  echo "rigyard-mac-client: the Mac has $free_mib MiB and $free_cpus CPUs free; the build takes about 2048 MiB and 2 CPUs and I need 4096 MiB and 1 CPU to stay free on top of that; not building" >&2
  exit 3
fi
mkdir -p "$out"
nice -n 10 cargo build --release --locked -p busfactory-rigyard-cli --features client-only -j 2
nice -n 10 cargo build --release --locked -p busfactory-rigyard-offrig --bin rigyard-wrap -j 2
for name in rigyard rigyard-wrap; do
  install -m 755 "${CARGO_TARGET_DIR:-target}/release/$name" "$out/.$name.new"
  codesign --verify "$out/.$name.new" 2>/dev/null || codesign --force --sign - "$out/.$name.new"
  codesign --verify "$out/.$name.new"
done
version=$("$out/.rigyard.new" --version)
for name in rigyard rigyard-wrap; do
  mv -f "$out/.$name.new" "$out/$name"
done
printf '%s\n' "$version" > "$out/rigyard.version"
(cd "$out" && shasum -a 256 rigyard > rigyard.sha256 && shasum -a 256 rigyard-wrap > rigyard-wrap.sha256)
echo "rigyard-mac-client: $version and rigyard-wrap staged in $out; install them yourself, this script does not, and rigs.json still needs a macOS offrig pinned by its sha256, which this script does not fetch"
