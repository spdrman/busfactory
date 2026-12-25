#!/bin/sh
set -eu

[ "$(id -u)" = 10001 ] || { echo "check-rustup: run as uid 10001, not $(id -u)" >&2; exit 1; }

listed=$(rustup toolchain list)
echo "$listed"
for wanted in "$@"; do
  echo "$listed" | grep -q "^$wanted" || { echo "check-rustup: toolchain $wanted is not in the image" >&2; exit 1; }
done

scratch=$(mktemp -d)
RUSTUP_HOME="$scratch" rustup toolchain install "${1:-stable}" --profile minimal
rm -rf "$scratch"
