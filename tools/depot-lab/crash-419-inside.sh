set -euo pipefail
cd /tmp
bf=/out/busfactory
api=http${DOCKER_HOST#tcp}
url=http://127.0.0.1:8787
SERVE=
fail() {
  echo "INSIDE FAILED: $*"
  echo "--- tasks"
  curl -s "$api/tasks" | grep -o '"Err":"\([^"\\]\|\\.\)*"' | sort | uniq -c | head -20 || true
  echo "--- coordinator"
  tail -60 serve.log
  exit 1
}
step() { printf '\n== %s %s\n' "$(date -u +%H:%M:%S)" "$*"; }
ok() { printf 'OK %s\n' "$*"; }
trap 'echo "INSIDE FAILED: line $LINENO: $BASH_COMMAND"; tail -60 serve.log' ERR

mkdir -p state
cat >tokens.json <<EOF
{"tokens":[{"principal":"op","token":"operator-token-012345","operator":true}]}
EOF
chmod 600 tokens.json
printf operator-token-012345 >op.token
cat >op.toml <<EOF
[server]
state_dir = "/tmp/state"
tokens_file = "/tmp/tokens.json"
[client]
token_file = "/tmp/op.token"
[limits]
start_timeout_seconds = 40
prepull_images = false
[images.rust]
reference = "$PASSENGER_IMAGE"
platform = { arch = "${LAB_ARCH:-amd64}" }
[images.slow]
reference = "$SLOW_IMAGE"
platform = { arch = "${LAB_ARCH:-amd64}" }
[images.late]
reference = "$LATE_IMAGE"
platform = { arch = "${LAB_ARCH:-amd64}" }
EOF
op() {
  if [ "$1" = submit ]; then
    shift
    $bf depot --config /tmp/op.toml submit --platform "${LAB_ARCH:-amd64}" "$@"
  else
    $bf depot --config /tmp/op.toml "$@"
  fi
}
submit() {
  op submit --cpu "$1" --memory 128MiB --idempotency-key "$2" -- sh -c "$3" 2>>client.log
}
serve() {
  $bf depot --config /tmp/op.toml serve >>serve.log 2>&1 &
  SERVE=$!
  for _ in $(seq 150); do op list --json >/dev/null 2>&1 && return; sleep 0.2; done
  fail "the coordinator did not come up"
}
kill9() { kill -KILL $SERVE; wait $SERVE 2>/dev/null || true; }
state() { op status "$1" --json | sed 's/.*"state":"\([a-z_]*\)".*"trip":{.*/\1/'; }
trip() { op status "$1" --json | grep -o '"number":[0-9]*' | head -1 | cut -d: -f2; }
service_of() { printf 'depot-local-%s-a%s\n' "$(printf '%s' "$1" | tr -d -)" "$2"; }
listed() { local all; all=$(curl -sf "$api/services") || return 0; printf '%s' "$all" | grep -q "\"Name\":\"$1\""; }
kill_in_window() {
  for _ in $(seq 480); do
    if ! listed "$3"; then
      [ "$(state "$1")" = "$2" ] || fail "passenger $1 is $(state "$1") once its service is gone, not $2: the journal was written before the kill"
      kill9
      echo "killed with $3 removed at the manager and passenger $1 still journalled as $2"
      return
    fi
    sleep 0.25
  done
  fail "the service $3 of passenger $1 was never removed"
}
until_trip() {
  for _ in $(seq $(( $3 * 2 ))); do [ "$(trip "$1")" = "$2" ] && return; sleep 0.5; done
  op status "$1" || true
  fail "passenger $1 never got trip $2"
}
sleep_until() { local left=$(( $1 - $(date +%s) )); [ $left -le 0 ] || sleep $left; }
many() { { grep -o "$1" || true; } | wc -l; }
count() { op list --state "$1" --limit 500 --json | many '"principal":'; }
passengers_total() { op list --limit 500 --json | many '"principal":'; }
services() { curl -sf "$api/services" | many '"Name":"depot-local-[^"]*"'; }
until_state() {
  for _ in $(seq $(( $3 * 2 ))); do [ "$(state "$1")" = "$2" ] && return; sleep 0.5; done
  op status "$1" || true
  fail "passenger $1 never became $2 (it is $(state "$1"))"
}
ends() {
  local code=0
  op wait "$1" --timeout 5m >wait.out 2>&1 || code=$?
  [ $code -eq "$2" ] || fail "passenger $1 exited $code, not $2: $(cat wait.out)"
}
once_in_logs() {
  [ "$(op logs "$1" | grep -cx "$2")" -eq 1 ] || fail "passenger $1 does not say '$2' exactly once: $(op logs "$1")"
}
all_settled() {
  for _ in $(seq $1); do
    [ $(( $(count queued) + $(count submitted) + $(count pending_capacity) + $(count starting) + $(count running) + $(count collecting) + $(count cancel_requested) )) -eq 0 ] && return
    sleep 1
  done
  op list --limit 100
  fail "passengers still unsettled after $1 s"
}

step "serve"
serve
for _ in $(seq 60); do op buses --json | grep -q '"backend_healthy":true' && break; sleep 0.5; done
op buses

step "auth on the real listener"
[ "$(curl -s -o /dev/null -w '%{http_code}' $url/v1/passengers)" = 401 ] || fail "no token was not refused"
[ "$(curl -s -o /dev/null -w '%{http_code}' -H 'Authorization: Bearer wrong-token-0123456789' $url/v1/passengers)" = 401 ] || fail "a wrong token was not refused"
ok "401 without a token and with a wrong one"

step "kill while a luggage is being staged"
mkdir src && git init -q src
head -c 96M /dev/urandom >src/blob
( cd src && op submit --cpu 1 --memory 128MiB --idempotency-key staged -- true >../staged.out 2>../staged.err ) &
client=$!
caught=
for _ in $(seq 12000); do
  if [ -n "$(ls -A state/staging 2>/dev/null)" ]; then kill9; caught=1; break; fi
  kill -0 $client 2>/dev/null || break
  sleep 0.01
done
[ -n "$caught" ] || fail "never caught an upload in progress"
code=0; wait $client || code=$?
[ $code -ne 0 ] || fail "the client was told it worked: $(cat staged.out)"
serve
[ "$(passengers_total)" -eq 0 ] || fail "a passenger exists for a luggage that never finished staging"
[ -z "$(ls -A state/staging)" ] || fail "the half upload was left behind"
passenger=$(cd src && op submit --cpu 1 --memory 128MiB --idempotency-key staged -- true 2>>../client.log)
ends "$passenger" 0
ok "killed mid staging: no passenger, nothing left over, the same key then makes one passenger (client exit $code)"
rm -r src

step "kill while services are being created"
create() { submit 1 "create-$1" "echo made-$1; sleep 5"; }
pids=()
for i in $(seq 12); do create $i >/dev/null & pids+=($!); done
for _ in $(seq 3000); do [ "$(services)" -ge 2 ] && break; sleep 0.01; done
kill9
echo "services at the manager when it died: $(services) of 12"
unanswered=0
for p in "${pids[@]}"; do wait $p || unanswered=$((unanswered + 1)); done
serve
echo "clients left without an answer: $unanswered; all 12 ask again with the same keys"
ids=()
for i in $(seq 12); do ids+=("$(create $i)"); done
[ "$(passengers_total)" -eq 13 ] || fail "expected 13 passengers, there are $(passengers_total): lost or made twice"
for i in $(seq 12); do ends "${ids[$((i - 1))]}" 0; once_in_logs "${ids[$((i - 1))]}" "made-$i"; done
for id in "${ids[@]}"; do [ "$(trip "$id")" = 1 ] || fail "$id got a second trip"; done
ok "12 passengers from 12 keys, one trip each, output once"

step "kill while a passenger is running"
passenger=$(submit 1 running 'echo begin; sleep 20; echo end; exit 5')
until_state "$passenger" running 60
kill9
sleep 5
serve
ends "$passenger" 5
once_in_logs "$passenger" begin
once_in_logs "$passenger" end
[ "$(trip "$passenger")" = 1 ] || fail "it got a second trip"
ok "the running passenger carried on and kept its exit code"

step "a passenger that ends while the coordinator is dead"
passenger=$(submit 1 away 'sleep 8; echo finished-alone')
until_state "$passenger" running 60
kill9
sleep 20
serve
ends "$passenger" 0
once_in_logs "$passenger" finished-alone
ok "collected after the restart"

step "kill during collection"
base=$(count succeeded)
ids=()
for i in $(seq 8); do ids+=("$(submit 1 collect-$i "sleep 4; echo got-$i")"); done
for _ in $(seq 600); do
  [ $(( $(count collecting) + $(count succeeded) )) -gt $base ] && break
  sleep 0.1
done
kill9
serve
for i in $(seq 8); do ends "${ids[$((i - 1))]}" 0; once_in_logs "${ids[$((i - 1))]}" "got-$i"; done
ok "all 8 succeeded with their output once"

step "twenty at once on six CPUs"
before=$(count succeeded)
pids=()
for i in $(seq 20); do
  submit 1 flood-$i 'timeout 12 sh -c "while :; do :; done"; echo flooded' >flood-$i.id &
  pids+=($!)
done
for p in "${pids[@]}"; do wait $p || fail "a submit failed"; done
peak=0; asked=
for _ in $(seq 600); do
  n=$(count running)
  [ "$n" -le $peak ] || peak=$n
  if [ -z "$asked" ] && [ "$n" -ge 4 ]; then sleep 2; echo DEPOT-STATS; asked=1; fi
  [ $(( $(count succeeded) - before )) -ge 20 ] && break
  sleep 0.5
done
[ $(( $(count succeeded) - before )) -eq 20 ] || fail "not all twenty succeeded"
ok "20 of 20 succeeded, at most $peak read as running at once"

step "a bus is cut off"
lost=$(submit 3 lost 'sleep 600')
until_state "$lost" running 60
echo DEPOT-PARTITION-B
until_state "$lost" outcome_unknown 180
sleep 15
[ "$(state "$lost")" = outcome_unknown ] && [ "$(trip "$lost")" = 1 ] || fail "an unknown outcome moved on by itself"
code=0; op retry "$lost" 2>retry.err || code=$?
[ $code -ne 0 ] && grep -q acknowledge retry.err || fail "a retry of an unknown outcome was not refused: $code $(cat retry.err)"
op retry "$lost" --acknowledge-unknown
sleep 5
ok "cut off: unknown, no rerun by itself, retry needs the acknowledgement, trip 2 is $(state "$lost")"
echo DEPOT-HEAL-B
until_state "$lost" running 180
[ "$(trip "$lost")" = 2 ] || fail "not the retried trip"
op cancel "$lost"
until_state "$lost" cancelled 120
ok "healed: trip 2 ran, then cancelled"

step "cancel while the bus cannot be heard"
held=$(submit 3 held 'sleep 600')
until_state "$held" running 60
echo DEPOT-PARTITION-B
sleep 6
op cancel "$held"
asked=$(date +%s)
kill_in_window "$held" cancel_requested "$(service_of "$held" 1)"
serve
sleep_until $(( asked + 45 ))
[ "$(state "$held")" = cancel_requested ] || fail "an unheard cancel reads $(state "$held")"
ok "still cancel_requested 45 s later"
echo DEPOT-HEAL-B
until_state "$held" cancelled 180
ok "cancelled once the bus answered"

step "an execution timeout killed between the removal and the journal"
passenger=$(op submit --cpu 3 --memory 128MiB --timeout 25s --idempotency-key deadline-kill -- sh -c 'sleep 600' 2>>client.log)
until_state "$passenger" running 60
sleep 21
echo DEPOT-PARTITION-B
kill_in_window "$passenger" running "$(service_of "$passenger" 1)"
serve
sleep 15
[ "$(state "$passenger")" = running ] || fail "after the restart the stopped passenger reads $(state "$passenger"), not running"
echo DEPOT-HEAL-B
until_state "$passenger" timed_out 180
[ "$(trip "$passenger")" = 1 ] || fail "the stopped passenger got a second trip"
op status "$passenger" | grep -q 'execution timeout' || fail "timed out for another reason: $(op status "$passenger")"
ok "killed after the removal: running while the bus is unheard, then timed_out on its first trip"

step "the manager stops answering"
passenger=$(submit 1 outage 'sleep 25; echo through-outage')
until_state "$passenger" running 60
echo DEPOT-PAUSE-A
sleep 10
late=$(timeout 30 $bf depot --config /tmp/op.toml submit --platform "${LAB_ARCH:-amd64}" --cpu 1 --memory 128MiB --idempotency-key late -- echo late 2>>client.log) \
  || fail "a submit did not get through during the outage"
sleep 40
[ "$(state "$late")" = queued ] || [ "$(state "$late")" = submitted ] || fail "the late passenger reads $(state "$late") with no manager"
[ "$(state "$passenger")" = running ] || fail "the running passenger reads $(state "$passenger") with no manager"
ok "no manager: accepted and held, nothing concluded"
echo DEPOT-UNPAUSE-A
until_state "$passenger" succeeded 180
until_state "$late" succeeded 180
once_in_logs "$passenger" through-outage
[ "$(trip "$passenger")" = 1 ] && [ "$(trip "$late")" = 1 ] || fail "something got a second trip"
ok "manager back: both succeeded on their first trip"

all_settled 120
[ "$(services)" -eq 0 ] || fail "$(services) depot services left behind"
ok "no depot service left"

step "a queue timeout killed between the removal and the journal"
echo DEPOT-PAUSE-REG
t0=$(date +%s)
passenger=$(op submit --image late --cpu 3 --memory 128MiB --queue-timeout 30s --idempotency-key expire-kill -- sh -c 'echo never' 2>>client.log)
until_state "$passenger" starting 60
sleep_until $(( t0 + 27 ))
echo DEPOT-PARTITION-B
kill_in_window "$passenger" starting "$(service_of "$passenger" 1)"
serve
sleep 15
[ "$(state "$passenger")" = starting ] || fail "after the restart the expired passenger reads $(state "$passenger"), not starting"
echo DEPOT-HEAL-B
until_state "$passenger" timed_out 180
[ "$(trip "$passenger")" = 1 ] || fail "the expired passenger got a second trip"
echo DEPOT-UNPAUSE-REG
echo "DEPOT-NEVER-STARTED $(service_of "$passenger" 1)"
ok "killed after the removal: starting while the bus is unheard, then timed_out on its first trip"

step "a requeue killed between the removal and the journal"
echo DEPOT-PAUSE-REG
passenger=$(op submit --image slow --cpu 3 --memory 128MiB --idempotency-key requeue-kill -- sh -c 'echo requeued' 2>>client.log)
until_state "$passenger" starting 60
t0=$(date +%s)
sleep_until $(( t0 + 36 ))
echo DEPOT-PARTITION-B
kill_in_window "$passenger" starting "$(service_of "$passenger" 1)"
serve
sleep 15
[ "$(state "$passenger")" = starting ] && [ "$(trip "$passenger")" = 1 ] || fail "after the restart the requeued passenger reads $(state "$passenger") on trip $(trip "$passenger")"
echo DEPOT-UNPAUSE-REG
echo DEPOT-HEAL-B
until_trip "$passenger" 2 180
echo "DEPOT-NEVER-STARTED $(service_of "$passenger" 1)"
until_state "$passenger" succeeded 180
if op logs "$passenger" | grep -qx requeued; then
  once_in_logs "$passenger" requeued
  ok "killed after the removal: trip 1 waited for the bus, then trip 2 ran and succeeded"
else
  op logs "$passenger" | grep -q "the manager ended the output with an error" || fail "trip 2 succeeded with neither its output nor the note that it was lost: $(op logs "$passenger")"
  ok "killed after the removal: trip 1 waited for the bus, then trip 2 ran and succeeded; the manager lost its output to an incomplete log stream and the logs say so"
fi

kill -TERM $SERVE
wait $SERVE
echo "INSIDE PASSED"
