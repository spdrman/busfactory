# Runs inside the lab, next to the manager (see demo-414.sh). Needs PASSENGER_IMAGE and DOCKER_HOST.
set -euo pipefail
cd /tmp
bf=/out/busfactory
fail() { echo "DEMO FAILED: $*"; echo "--- coordinator"; tail -50 serve.log; exit 1; }
step() { printf '\n== %s %s\n' "$(date -u +%H:%M:%S)" "$*"; }

mkdir -p state
cat >tokens.json <<EOF
{"tokens":[{"principal":"alice","token":"alice-token-0123456789"},
           {"principal":"bob","token":"bob-token-0123456789abc"},
           {"principal":"op","token":"operator-token-012345","operator":true}]}
EOF
chmod 600 tokens.json
for who in alice bob op; do
  case $who in
    alice) printf alice-token-0123456789 >$who.token ;;
    bob) printf bob-token-0123456789abc >$who.token ;;
    op) printf operator-token-012345 >$who.token ;;
  esac
  cat >$who.toml <<EOF
[server]
state_dir = "/tmp/state"
tokens_file = "/tmp/tokens.json"
[client]
token_file = "/tmp/$who.token"
[images.rust]
reference = "$PASSENGER_IMAGE"
EOF
done
alice() { $bf depot --config alice.toml "$@"; }
bob() { $bf depot --config bob.toml "$@"; }
op() { $bf depot --config op.toml "$@"; }

serve() {
  $bf depot --config op.toml serve >>serve.log 2>&1 &
  SERVE=$!
  for _ in $(seq 100); do op list --json >/dev/null 2>&1 && return; sleep 0.2; done
  fail "the coordinator did not come up"
}
count() { op list --state "$1" --limit 100 --json | grep -o '"principal":' | wc -l; }
wait_count() { # state at-least
  for _ in $(seq 240); do [ "$(count "$1")" -ge "$2" ] && return; sleep 0.5; done
  op list
  fail "never saw $2 passengers $1"
}

step "serve and doctor"
serve
for _ in $(seq 60); do op buses --json | grep -q '"backend_healthy":true' && break; sleep 0.5; done
doctor_rc=0
doctor_out=$($bf --config op.toml doctor --depot 2>&1) || doctor_rc=$?
echo "$doctor_out"
if echo "$doctor_out" | grep '^FAIL' | grep -qv 'load report'; then fail "doctor found a problem"; fi
if [ "$doctor_rc" -ne 0 ] && ! echo "$doctor_out" | grep -q '^FAIL'; then fail "doctor exited $doctor_rc without a failed check"; fi
op buses

step "two clients submit eight 2 CPU passengers into 6 CPUs"
passengers=()
for i in 1 2 3 4; do
  passengers+=("$(alice submit --cpu 2 --memory 128MiB --idempotency-key a$i -- sh -c "echo alice $i; sleep 20")")
  passengers+=("$(bob submit --cpu 2 --memory 128MiB --idempotency-key b$i -- sh -c "echo bob $i; sleep 20")")
done
wait_count running 3
wait_count pending_capacity 1
op list
op buses
[ "$(count running)" -le 3 ] || fail "more than three 2 CPU passengers run on 6 CPUs"

step "restart the coordinator with passengers running and pending"
kill -TERM $SERVE
wait $SERVE
serve
[ "$(op list --limit 100 --json | grep -o '"principal":' | wc -l)" -eq 8 ] || fail "a passenger was lost over the restart"

step "Ctrl-C detaches"
last=${passengers[7]}
# the binary itself, not the shell function, so the signal reaches it
$bf depot --config bob.toml wait "$last" >wait.out 2>wait.err &
waiter=$!
sleep 2
kill -INT $waiter
code=0; wait $waiter || code=$?
cat wait.err
[ $code -eq 130 ] || fail "an interrupted wait exited $code"
bob status "$last"
bob status "$last" --json | grep -q '"state":"cancel' && fail "Ctrl-C cancelled the passenger"

step "cancel one passenger"
bob cancel "$last"
code=0; bob wait "$last" --timeout 120s || code=$?
[ $code -eq 203 ] || fail "the cancelled passenger's wait exited $code"

step "the rest run as capacity frees"
i=0
for passenger in "${passengers[@]:0:7}"; do
  if [ $((i % 2)) -eq 0 ]; then who=alice; else who=bob; fi
  $who wait "$passenger" --timeout 5m --json >done.json || fail "passenger $passenger exited $?: $(cat done.json)"
  i=$((i + 1))
done
op list
[ "$(count succeeded)" -eq 7 ] || fail "not all seven succeeded"

step "a command's exit code and a passenger that can never fit"
bad=$(alice submit --cpu 1 --memory 64MiB -- sh -c 'exit 7')
code=0; alice wait "$bad" --timeout 2m || code=$?
[ $code -eq 7 ] || fail "exit 7 came back as $code"
big=$(alice submit --cpu 12 --memory 64MiB -- true)
code=0; alice wait "$big" --timeout 2m || code=$?
[ $code -eq 206 ] || fail "an oversized passenger exited $code"

kill -TERM $SERVE
wait $SERVE
echo "DEMO PASSED"
