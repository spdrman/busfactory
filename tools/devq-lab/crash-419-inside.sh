# Runs inside the lab, next to the manager (see crash-419.sh): the real coordinator, killed with SIGKILL,
# cut off from a worker and from the manager. Needs JOB_IMAGE and DOCKER_HOST. Every job asks for at least
# one CPU, so the outer script can bound how many containers a node ever holds.
# Lines starting DEVQ- ask the outer script to do something only it can do.
set -euo pipefail
cd /tmp
bf=/out/busfactory
api=http${DOCKER_HOST#tcp}
url=http://127.0.0.1:8787
SERVE=
fail() { echo "INSIDE FAILED: $*"; echo "--- coordinator"; tail -60 serve.log; exit 1; }
step() { printf '\n== %s %s\n' "$(date -u +%H:%M:%S)" "$*"; }
ok() { printf 'OK %s\n' "$*"; }
# a command that fails outside `fail` must not end the run without saying where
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
[images.rust]
reference = "$JOB_IMAGE"
EOF
op() { $bf --devq --config /tmp/op.toml "$@"; }
submit() { # cpus key script
  op submit --cpu "$1" --memory 128MiB --idempotency-key "$2" -- sh -c "$3" 2>>client.log
}
serve() {
  $bf --devq --config /tmp/op.toml serve >>serve.log 2>&1 &
  SERVE=$!
  for _ in $(seq 150); do op list --json >/dev/null 2>&1 && return; sleep 0.2; done
  fail "the coordinator did not come up"
}
kill9() { kill -KILL $SERVE; wait $SERVE 2>/dev/null || true; }
# state, attempt number and exit code of a job, out of its JSON
state() { op status "$1" --json | sed 's/.*"state":"\([a-z_]*\)".*"attempt":{.*/\1/'; }
attempt() { op status "$1" --json | grep -o '"number":[0-9]*' | head -1 | cut -d: -f2; }
# how often a pattern occurs on stdin; none is a count of 0, not a failure (grep alone would end the run)
many() { { grep -o "$1" || true; } | wc -l; }
count() { op list --state "$1" --limit 500 --json | many '"principal":'; }
jobs_total() { op list --limit 500 --json | many '"principal":'; }
services() { curl -sf "$api/services" | many '"Name":"devq-local-[^"]*"'; }
until_state() { # job state seconds
  for _ in $(seq $(( $3 * 2 ))); do [ "$(state "$1")" = "$2" ] && return; sleep 0.5; done
  op status "$1" || true
  fail "job $1 never became $2 (it is $(state "$1"))"
}
# waits for a job and checks how it ended
ends() { # job exit-code
  local code=0
  op wait "$1" --timeout 5m >wait.out 2>&1 || code=$?
  [ $code -eq "$2" ] || fail "job $1 exited $code, not $2: $(cat wait.out)"
}
once_in_logs() { # job line
  [ "$(op logs "$1" | grep -cx "$2")" -eq 1 ] || fail "job $1 does not say '$2' exactly once: $(op logs "$1")"
}
all_settled() { # seconds
  for _ in $(seq $1); do
    [ $(( $(count queued) + $(count submitted) + $(count pending_capacity) + $(count starting) + $(count running) + $(count collecting) + $(count cancel_requested) )) -eq 0 ] && return
    sleep 1
  done
  op list --limit 100
  fail "jobs still unsettled after $1 s"
}

step "serve"
serve
for _ in $(seq 60); do op workers --json | grep -q '"backend_healthy":true' && break; sleep 0.5; done
op workers

step "auth on the real listener"
[ "$(curl -s -o /dev/null -w '%{http_code}' $url/v1/jobs)" = 401 ] || fail "no token was not refused"
[ "$(curl -s -o /dev/null -w '%{http_code}' -H 'Authorization: Bearer wrong-token-0123456789' $url/v1/jobs)" = 401 ] || fail "a wrong token was not refused"
ok "401 without a token and with a wrong one"

step "kill while a snapshot is being staged"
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
[ "$(jobs_total)" -eq 0 ] || fail "a job exists for a snapshot that never finished staging"
[ -z "$(ls -A state/staging)" ] || fail "the half upload was left behind"
job=$(cd src && op submit --cpu 1 --memory 128MiB --idempotency-key staged -- true 2>>../client.log)
ends "$job" 0
ok "killed mid staging: no job, nothing left over, the same key then makes one job (client exit $code)"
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
[ "$(jobs_total)" -eq 13 ] || fail "expected 13 jobs, there are $(jobs_total): lost or made twice"
for i in $(seq 12); do ends "${ids[$((i - 1))]}" 0; once_in_logs "${ids[$((i - 1))]}" "made-$i"; done
for id in "${ids[@]}"; do [ "$(attempt "$id")" = 1 ] || fail "$id got a second attempt"; done
ok "12 jobs from 12 keys, one attempt each, output once"

step "kill while a job is running"
job=$(submit 1 running 'echo begin; sleep 20; echo end; exit 5')
until_state "$job" running 60
kill9
sleep 5
serve
ends "$job" 5
once_in_logs "$job" begin
once_in_logs "$job" end
[ "$(attempt "$job")" = 1 ] || fail "it got a second attempt"
ok "the running job carried on and kept its exit code"

step "a job that ends while the coordinator is dead"
job=$(submit 1 away 'sleep 8; echo finished-alone')
until_state "$job" running 60
kill9
sleep 20
serve
ends "$job" 0
once_in_logs "$job" finished-alone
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
  if [ -z "$asked" ] && [ "$n" -ge 4 ]; then sleep 2; echo DEVQ-STATS; asked=1; fi
  [ $(( $(count succeeded) - before )) -ge 20 ] && break
  sleep 0.5
done
[ $(( $(count succeeded) - before )) -eq 20 ] || fail "not all twenty succeeded"
# devq's own states lag the nodes by a pass, so the bound itself is judged from the nodes' events
ok "20 of 20 succeeded, at most $peak read as running at once"

step "a worker is cut off"
# three CPUs only fit on node b
lost=$(submit 3 lost 'sleep 600')
until_state "$lost" running 60
echo DEVQ-PARTITION-B
until_state "$lost" outcome_unknown 180
sleep 15
[ "$(state "$lost")" = outcome_unknown ] && [ "$(attempt "$lost")" = 1 ] || fail "an unknown outcome moved on by itself"
code=0; op retry "$lost" 2>retry.err || code=$?
[ $code -ne 0 ] && grep -q acknowledge retry.err || fail "a retry of an unknown outcome was not refused: $code $(cat retry.err)"
op retry "$lost" --acknowledge-unknown
sleep 5
ok "cut off: unknown, no rerun by itself, retry needs the acknowledgement, attempt 2 is $(state "$lost")"
echo DEVQ-HEAL-B
until_state "$lost" running 180
[ "$(attempt "$lost")" = 2 ] || fail "not the retried attempt"
op cancel "$lost"
until_state "$lost" cancelled 120
ok "healed: attempt 2 ran, then cancelled"

step "cancel while the worker cannot be heard"
held=$(submit 3 held 'sleep 600')
until_state "$held" running 60
echo DEVQ-PARTITION-B
# long enough for the cable to be out, short of the manager noticing
sleep 6
op cancel "$held"
sleep 45
[ "$(state "$held")" = cancel_requested ] || fail "an unheard cancel reads $(state "$held")"
ok "still cancel_requested 45 s later"
echo DEVQ-HEAL-B
until_state "$held" cancelled 180
ok "cancelled once the worker answered"

step "the manager stops answering"
job=$(submit 1 outage 'sleep 25; echo through-outage')
until_state "$job" running 60
echo DEVQ-PAUSE-A
sleep 10
late=$(timeout 30 $bf --devq --config /tmp/op.toml submit --cpu 1 --memory 128MiB --idempotency-key late -- echo late 2>>client.log) \
  || fail "a submit did not get through during the outage"
sleep 40
[ "$(state "$late")" = queued ] || [ "$(state "$late")" = submitted ] || fail "the late job reads $(state "$late") with no manager"
[ "$(state "$job")" = running ] || fail "the running job reads $(state "$job") with no manager"
ok "no manager: accepted and held, nothing concluded"
echo DEVQ-UNPAUSE-A
# a worker may read as unreachable for a moment after the manager returns, so not `wait`
until_state "$job" succeeded 180
until_state "$late" succeeded 180
once_in_logs "$job" through-outage
[ "$(attempt "$job")" = 1 ] && [ "$(attempt "$late")" = 1 ] || fail "something got a second attempt"
ok "manager back: both succeeded on their first attempt"

all_settled 120
[ "$(services)" -eq 0 ] || fail "$(services) devq services left behind"
ok "no devq service left"
kill -TERM $SERVE
wait $SERVE
echo "INSIDE PASSED"
