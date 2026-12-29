#!/bin/sh
set -u
HERE=$(pwd)
OUT=${RY12_OUT:-$HERE/docs/rigyard/ry-12/evidence}
mkdir -p "$OUT"
status=0
step() {
    name=$1
    shift
    echo "=== $name"
    "$@" > "$OUT/$name.log" 2>&1
    code=$?
    grep -E '^(test |error|test result|source at|native build)' "$OUT/$name.log" | cut -c1-300
    grep -E -A6 'panicked' "$OUT/$name.log" | cut -c1-600 | head -40
    echo "exit $code"
    [ "$code" -eq 0 ] || status=1
}
step host_866 cargo test --locked -p busfactory-rigyard-admission --test host_866 --no-fail-fast -- --test-threads=1
step feed_866 cargo test --locked -p busfactory-rigyard-wf --test feed_866 --no-fail-fast
step installed_build_866 sh docs/rigyard/ry-07/run-wf.sh tests the_installed_build_lists_a_rigyard_waiter_in_the_machine_view_866
RY14_OUT="$OUT/l" sh docs/rigyard/ry-14/run-l.sh
[ $? -eq 0 ] || status=1
exit $status
