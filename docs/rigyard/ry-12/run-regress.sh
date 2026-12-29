#!/bin/sh
set -u
status=0
sh docs/rigyard/ry-12/run-verify.sh > /tmp/verify.log 2>&1 || status=1
echo "=== verify, wf suites, workspace guard"
grep -E '^(test result|error|test .* FAILED)' /tmp/verify.log | cut -c1-200
cargo build --locked -p busfactory-rigyard-wf -p busfactory-rigyard-cli -p busfactory-rigyard-launch > /tmp/build.log 2>&1 || status=1
echo "=== cli and admission crates, wf cutover"
cargo test --locked -p busfactory-rigyard-cli -p busfactory-rigyard-admission --no-fail-fast > /tmp/cli.log 2>&1 || status=1
cargo test --locked -p busfactory-rigyard-wf --test cutover_860 > /tmp/cutover.log 2>&1 || status=1
grep -E '^(test result|error|test .* FAILED)' /tmp/cli.log /tmp/cutover.log | cut -c1-200
grep -E -A4 'panicked' /tmp/cli.log /tmp/cutover.log | cut -c1-300 | head -30
echo "=== clippy"
cargo clippy --locked --no-deps -p busfactory-rigyard-admission -p busfactory-rigyard-cli -p busfactory-rigyard-wf --all-targets -- -D warnings 2>&1 | tail -3
echo "status $status"
exit $status
