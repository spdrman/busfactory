# Runs inside the lab, next to the manager (see accept-424.sh): the real coordinator with runners,
# five principals submitting on their own worktrees (four over the CLI, one over MCP), and the
# screen looking at the same fleet. Needs PASSENGER_IMAGE (the reference bus image), HOST_IP and
# DOCKER_HOST. AT-nn are the ids of the EPIC's acceptance matrix (#409, section 8).
set -euo pipefail
cd /tmp
bf=/out/busfactory
export HOME=/tmp/home TERM=xterm-256color
mkdir -p "$HOME" state
SERVE=
fail() { echo "INSIDE FAILED: $*"; echo "--- coordinator"; tail -60 serve.log; exit 1; }
step() { printf '\n== %s %s\n' "$(date -u +%H:%M:%S)" "$*"; }
ok() { printf 'OK %s\n' "$*"; }
trap 'echo "INSIDE FAILED: line $LINENO: $BASH_COMMAND"; tail -60 serve.log' ERR

openssl req -x509 -newkey rsa:2048 -nodes -days 1 -keyout ca.key -out ca.crt -subj "/CN=depot lab CA" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign" 2>/dev/null
openssl req -newkey rsa:2048 -nodes -keyout server.key -out server.csr -subj "/CN=depot" 2>/dev/null
printf 'subjectAltName=IP:%s\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n' "$HOST_IP" >server.ext
openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 1 -extfile server.ext -out server.crt 2>/dev/null

drivers="driver1 driver2 driver3 driver4 driver5"
{
  printf '{"tokens":[{"principal":"op","token":"operator-token-012345","operator":true}'
  for a in $drivers; do printf ',{"principal":"%s","token":"%s-token-0123456789"}' $a $a; done
  printf ']}\n'
} >tokens.json
chmod 600 tokens.json
printf operator-token-012345 >op.token
for a in $drivers; do printf '%s-token-0123456789' $a >$a.token; done
for who in op $drivers; do
  cat >$who.toml <<EOF
[server]
listen = "0.0.0.0:8443"
state_dir = "/tmp/state"
tokens_file = "/tmp/tokens.json"
tls_cert = "/tmp/server.crt"
tls_key = "/tmp/server.key"
bus_url = "https://$HOST_IP:8443"
bus_ca = "/tmp/ca.crt"
[client]
url = "https://$HOST_IP:8443"
ca_file = "/tmp/ca.crt"
token_file = "/tmp/$who.token"
[images.rust]
reference = "$PASSENGER_IMAGE"
EOF
done

# One git worktree per driver: a committed file, an uncommitted change to it and an untracked file.
# No remote anywhere, so nothing can have been pushed (AT-15).
for a in $drivers; do
  git init -q $a.work
  echo committed >$a.work/who
  git -C $a.work add who
  git -C $a.work -c user.email=lab@depot -c user.name=lab commit -qm one
  echo "uncommitted $a" >$a.work/who
  echo "untracked $a" >$a.work/extra
done

as() { # principal, then depot words; runs in that driver's worktree
  local who=$1; shift
  if [ -d /tmp/$who.work ]; then (cd /tmp/$who.work && $bf depot --config /tmp/$who.toml "$@"); else $bf depot --config /tmp/$who.toml "$@"; fi
}
op() { as op "$@"; }
serve() {
  $bf depot --config /tmp/op.toml serve >>serve.log 2>&1 &
  SERVE=$!
  for _ in $(seq 150); do op list --json >/dev/null 2>&1 && return; sleep 0.2; done
  fail "the coordinator did not come up"
}
many() { { grep -o "$1" || true; } | wc -l; }
count() { op list --state "$1" --limit 500 --json | many '"principal":'; }
state() { op status "$1" --json | sed 's/.*"state":"\([a-z_]*\)".*"trip":{.*/\1/'; }
field() { grep -o "\"$1\":\"[^\"]*\"" | head -1 | cut -d'"' -f4; }
until_state() { # passenger state seconds
  for _ in $(seq $(( $3 * 2 ))); do [ "$(state "$1")" = "$2" ] && return; sleep 0.5; done
  op status "$1" || true
  fail "passenger $1 never became $2 (it is $(state "$1"))"
}
exits() { # expected-code command...
  local want=$1 code=0; shift
  "$@" >exits.out 2>&1 || code=$?
  [ $code -eq "$want" ] || fail "$* exited $code, not $want: $(cat exits.out)"
}

step "serve, doctor, two buses"
serve
for _ in $(seq 60); do op buses --json | grep -q '"backend_healthy":true' && break; sleep 0.5; done
doctor_rc=0
doctor_out=$($bf --config /tmp/op.toml doctor --depot 2>&1) || doctor_rc=$?
echo "$doctor_out"
if echo "$doctor_out" | grep '^FAIL' | grep -qv 'load report'; then fail "doctor found a problem"; fi
if [ "$doctor_rc" -ne 0 ] && ! echo "$doctor_out" | grep -q '^FAIL'; then fail "doctor exited $doctor_rc without a failed check"; fi
op buses
[ "$(op buses --json | many '"eligible":true')" -eq 2 ] || fail "not two eligible buses"

# ---- MCP: one stdio server as driver5, spoken to in JSON-RPC lines.
mcp_id=0
coproc MCP { cd /tmp/driver5.work && exec $bf mcp --depot --allow depot-control --config /tmp/driver5.toml 2>/tmp/mcp.err; }
mcp_send() { printf '%s\n' "$1" >&"${MCP[1]}"; }
mcp_read() { # id; leaves the answer in $answer
  while IFS= read -r -t 90 answer <&"${MCP[0]}"; do
    case $answer in *"\"id\":$1,"*|*"\"id\":$1}"*) return 0 ;; esac
  done
  fail "no MCP answer to $1: $(cat /tmp/mcp.err)"
}
mcp() { # tool arguments-json; not in a subshell, the pipes would be closed there
  mcp_id=$((mcp_id + 1))
  mcp_send "{\"jsonrpc\":\"2.0\",\"id\":$mcp_id,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}"
  mcp_read $mcp_id
}
mcp_send '{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"depot-accept","version":"1"}}}'
mcp_read 0
mcp_send '{"jsonrpc":"2.0","method":"notifications/initialized"}'

pids=()
wait_passengers() { local p; for p in "${pids[@]}"; do wait "$p" || fail "a submit failed: $(cat ./*.err)"; done; pids=(); }

step "five clients submit ten 2 CPU passengers into 6 CPUs (AT-01, AT-02, AT-05, AT-11, AT-15)"
# long enough that three still overlap when a busy host takes a while to start each container
work='cat who extra; sleep 60; mkdir -p out; cat who extra > out/result'
for a in driver1 driver2 driver3 driver4; do
  for n in 1 2; do
    as $a submit --cpu 2 --memory 256MiB --idempotency-key $a-$n --require-parcel out/result -- sh -c "$work" >$a-$n.id 2>$a-$n.err &
    pids+=($!)
  done
done
for n in 1 2; do
  mcp depot_submit "{\"workspace\":\".\",\"argv\":[\"sh\",\"-c\",\"$work\"],\"cpu\":\"2\",\"memory\":\"256MiB\",\"idempotency_key\":\"driver5-$n\",\"required_parcels\":[\"out/result\"]}"
  printf '%s' "$answer" | field ticket_id >driver5-$n.id
  [ -s driver5-$n.id ] || fail "MCP submit: $answer"
done
wait_passengers
for _ in $(seq 600); do [ "$(count running)" -ge 3 ] && break; sleep 0.5; done
running=$(count running); pending=$(count pending_capacity)
op list; op buses
[ "$running" -eq 3 ] || fail "expected three 2 CPU passengers running on 6 CPUs, saw $running"
[ "$pending" -ge 1 ] || fail "nothing waits for capacity"
ok "AT-01 $running running, $pending pending_capacity, seat reservations fit per bus"
: >buses.seen
peak=$running
for _ in $(seq 600); do
  n=$(count running); [ "$n" -le "$peak" ] || peak=$n
  [ "$(count succeeded)" -ge 10 ] && break
  sleep 1
done
[ "$peak" -le 3 ] || fail "$peak passengers ran at once on 6 CPUs"
for a in $drivers; do
  for n in 1 2; do
    passenger=$(cat $a-$n.id)
    exits 0 as $a wait "$passenger" --timeout 10m
    grep -o '^bus .*' exits.out >>buses.seen
    as $a logs "$passenger" >$a.log
    grep -qx "uncommitted $a" $a.log && grep -qx "untracked $a" $a.log || fail "$a did not get its own tree: $(cat $a.log)"
    rm -rf got && as $a parcels fetch "$passenger" --output /tmp/got >/dev/null
    want=$(cat /tmp/$a.work/who /tmp/$a.work/extra | sha256sum | cut -d' ' -f1)
    [ "$(sha256sum got/out/result | cut -d' ' -f1)" = "$want" ] || fail "$a: parcel bytes differ"
    as $a parcels list "$passenger" | grep -q "$want" || fail "$a: listed digest differs"
  done
done
[ "$(sort -u buses.seen | wc -l)" -eq 2 ] || fail "not both buses ran passengers: $(cat buses.seen)"
ok "AT-02 AT-05 AT-11 AT-15 ten passengers from five clients ran on both buses with their own uncommitted source, digests match, none resubmitted"

step "enough free in all, not enough on one bus (AT-03)"
# 3 CPUs only fit the 4 CPU bus, then 1.5 only fit the 2 CPU bus: 1 and 0.5 are left over
big=$(as driver2 submit --cpu 3 --memory 128MiB -- sleep 300)
until_state "$big" running 300
small=$(as driver2 submit --cpu 1.5 --memory 128MiB -- sleep 300)
until_state "$small" running 300
split=$(as driver2 submit --cpu 1.25 --memory 128MiB -- true)
until_state "$split" pending_capacity 300
sleep 10
[ "$(state "$split")" = pending_capacity ] || fail "a passenger that fits on no bus moved: $(state "$split")"
as driver2 cancel "$small" >/dev/null
exits 0 as driver2 wait "$split" --timeout 10m
as driver2 cancel "$big" >/dev/null
until_state "$big" cancelled 300
ok "AT-03 1.5 CPUs free in two pieces did not take a 1.25 CPU passenger; it ran once one bus had room"

step "the same fleet over CLI and MCP, and one driver cannot touch another's passenger (AT-13, AT-14)"
mine=$(cat driver5-1.id)
exits 0 as driver5 status "$mine"
mcp depot_status "{\"ticket_id\":\"$mine\"}"
case $answer in *succeeded*) ;; *) fail "MCP does not see its passenger as succeeded: $answer" ;; esac
mcp depot_status "{\"ticket_id\":\"$(cat driver1-1.id)\"}"
case $answer in *permission_denied*) ;; *) fail "MCP read another principal's passenger: $answer" ;; esac
exits 202 as driver2 status "$(cat driver1-1.id)"
grep -q permission_denied exits.out || fail "no permission_denied code: $(cat exits.out)"
[ "$(curl -s --cacert ca.crt -o /dev/null -w '%{http_code}' "https://$HOST_IP:8443/v1/passengers")" = 401 ] || fail "no token was not refused"
mcp depot_parcels "{\"ticket_id\":\"$mine\"}"
parcel=$(printf '%s' "$answer" | field id)
mcp depot_fetch_parcel "{\"ticket_id\":\"$mine\",\"parcel_id\":\"$parcel\",\"destination\":\"fetched-by-mcp\"}"
cmp /tmp/driver5.work/fetched-by-mcp <(cat /tmp/driver5.work/who /tmp/driver5.work/extra) || fail "MCP fetched other bytes: $answer"
rm /tmp/driver5.work/fetched-by-mcp
ok "AT-13 AT-14 ownership and codes agree; MCP fetched the verified parcel"

step "exit codes, missing parcels, an impossible passenger, idempotency (AT-04, AT-07, AT-12, AT-20)"
passenger=$(as driver1 submit --cpu 1 --memory 128MiB -- sh -c 'exit 7'); exits 7 as driver1 wait "$passenger" --timeout 10m
passenger=$(as driver1 submit --cpu 1 --memory 128MiB --require-parcel nothing -- true); exits 1 as driver1 wait "$passenger" --timeout 10m
as driver1 status "$passenger" --json | grep -q '"error_code":"parcel_missing"' || fail "no parcel_missing: $(as driver1 status "$passenger" --json)"
passenger=$(as driver1 submit --cpu 12 --memory 128MiB -- true); exits 206 as driver1 wait "$passenger" --timeout 10m
for i in 1 2 3 4 5; do as driver2 submit --cpu 1 --memory 128MiB --idempotency-key same -- true >same-$i.id 2>same-$i.err & pids+=($!); done
wait_passengers
[ "$(cat same-*.id | sort -u | wc -l)" -eq 1 ] || fail "one key made several passengers: $(cat same-*.id)"
exits 0 as driver2 wait "$(cat same-1.id)" --timeout 10m
ok "AT-04 AT-07 AT-12 AT-20 exit 7 kept, missing parcel is not success, 12 CPUs unschedulable, five submits one passenger"

step "what a passenger can see (AT-13)"
passenger=$(as driver1 submit --cpu 1 --memory 128MiB -- sh -c 'id -u; stat -Lc "%u:%g %a" /run/secrets/depot-token /run/secrets/depot-ca; test ! -e /var/run/docker.sock && echo no-socket; grep NoNewPrivs /proc/self/status')
exits 0 as driver1 wait "$passenger" --timeout 10m
as driver1 logs "$passenger" | tee passenger.log
[ "$(grep -cx '10001:10001 400' passenger.log)" -eq 2 ] || fail "the secrets are not 10001 mode 0400"
grep -qx no-socket passenger.log || fail "a passenger sees a Docker socket"
ok "AT-13 secrets are 10001 0400 and the runner read them; no Docker socket"

step "a wait that gives up, then cancel from the CLI and from MCP (AT-08, AT-19)"
one=$(as driver3 submit --cpu 1 --memory 128MiB -- sleep 300)
two=$(as driver5 submit --cpu 1 --memory 128MiB -- sleep 300)
queued=$(as driver3 submit --cpu 4 --memory 128MiB -- sleep 300)
blocker=$(as driver3 submit --cpu 4 --memory 128MiB -- sleep 300)
until_state "$one" running 300
until_state "$two" running 300
exits 209 as driver3 wait "$one" --timeout 3s
[ "$(state "$one")" = running ] || fail "an expired wait changed the passenger"
mcp depot_wait "{\"ticket_id\":\"$two\",\"timeout_ms\":1000}"
case $answer in *'"terminal":false'*) ;; *) fail "MCP wait: $answer" ;; esac
for j in "$queued" "$blocker"; do as driver3 cancel "$j" >/dev/null; until_state "$j" cancelled 300; done
as driver3 cancel "$one" >/dev/null
exits 203 as driver3 wait "$one" --timeout 10m
mcp depot_cancel "{\"ticket_id\":\"$two\"}"
until_state "$two" cancelled 300
ok "AT-08 AT-19 waits detach; pending and running passengers cancelled over CLI and MCP, confirmed"

step "the screen sees the same passenger and cancels it (AT-14, AT-18)"
seen=$(as op submit --cpu 1 --memory 128MiB -- sh -c 'sleep 300; echo zanzibar')
until_state "$seen" running 300
{ sleep 20; printf '/zanzibar\r'; sleep 3; printf '\r'; sleep 6; printf 'c'; sleep 2; printf 'y'; sleep 8; printf '\033'; sleep 1; printf '\033'; sleep 1; printf '\003'; sleep 0.3; printf '\003'; sleep 2; } \
  | timeout 180 script -qfc "stty cols 160 rows 48 && exec $bf depot --config /tmp/op.toml" tui.raw >/dev/null 2>&1 || true
grep -q zanzibar tui.raw || fail "the screen never showed the passenger"
grep -q 'cancel passenger' tui.raw || fail "the screen never asked about the cancel"
grep -q $'\033\\[?1049l' tui.raw || fail "the terminal was not given back"
until_state "$seen" cancelled 300
ok "AT-14 AT-18 the screen listed it, asked, cancelled it, and restored the terminal"

step "SIGKILL the coordinator with work running and queued (AT-09)"
ids=()
for n in 1 2 3 4 5 6; do ids+=("$(as driver4 submit --cpu 2 --memory 128MiB --idempotency-key crash-$n -- sh -c "echo begin-$n; sleep 30; echo end-$n")"); done
until_state "${ids[0]}" running 300
kill -KILL $SERVE; wait $SERVE 2>/dev/null || true
exits 202 as driver4 status "${ids[0]}"
serve
n=0
for j in "${ids[@]}"; do
  n=$((n + 1))
  exits 0 as driver4 wait "$j" --timeout 10m
  [ "$(as driver4 logs "$j" | grep -cx "end-$n")" -eq 1 ] || fail "passenger $j did not print its end exactly once"
  as driver4 status "$j" --json | grep -q '"number":1' || fail "passenger $j got a second trip"
done
ok "AT-09 six passengers over a coordinator kill: one trip each, output once"

# a finished service goes on the pass after its result is journalled; stopping before that would leave it
api=http${DOCKER_HOST#tcp}
for _ in $(seq 240); do
  left=$({ curl -sf "$api/services"; curl -sf "$api/secrets"; } | many '"Name":"depot-')
  [ "$left" -eq 0 ] && break
  sleep 1
done
[ "$left" -eq 0 ] || fail "$left depot services or secrets were not cleaned up"
ok "AT-16 every service and secret of ours is gone"

kill -TERM $SERVE
wait $SERVE || true
echo "INSIDE PASSED"
