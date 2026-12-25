#!/usr/bin/env bash
set -euo pipefail
cd /src
find crates -name '*.rs' -exec touch {} +
out=/target/lab-out
mkdir -p $out
cargo build -p busfactory -p busfactory-depot-runner
cp /target/debug/busfactory $out/busfactory
cp /target/debug/depot-runner $out/depot-runner-arm64
test_binary=$(cargo test -p busfactory-depot --test lab_setup_577 --no-run 2>&1 | sed -n 's/.*Executable tests\/lab_setup_577.rs (\(.*\))/\1/p')
cp "$test_binary" $out/lab_setup_577
apt-get update -qq
apt-get install -y -qq gcc-x86-64-linux-gnu libc6-dev-amd64-cross >/dev/null
rustup target add x86_64-unknown-linux-gnu
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc
export CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc
cargo build -p busfactory-depot-runner --target x86_64-unknown-linux-gnu
cp /target/x86_64-unknown-linux-gnu/debug/depot-runner $out/depot-runner-amd64
ls -l $out
file $out/depot-runner-arm64 $out/depot-runner-amd64 2>/dev/null || true
