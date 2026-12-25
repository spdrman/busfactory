set -euo pipefail
cd /tmp
bf=/out/busfactory
export HOME=/tmp/home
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

printf '{"tokens":[{"principal":"op","token":"operator-token-012345","operator":true},{"principal":"alice","token":"alice-token-0123456789"}]}\n' >tokens.json
chmod 600 tokens.json
printf operator-token-012345 >op.token
printf alice-token-0123456789 >alice.token
for who in op alice; do
  cat >$who.toml <<EOF
[fleet]
manager_takes_passengers = true
bus_engines = { "$BUS_NAME" = "tcp://127.0.0.1:2375" }
[server]
listen = "0.0.0.0:8443"
state_dir = "/tmp/state"
reserve = { cpu = "1", memory = "1GiB" }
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
platform = { arch = "arm64" }
EOF
done
sed '/^bus_engines/d' op.toml >noengine.toml

git init -q proj
mkdir -p proj/src
printf '[package]\nname = "proof"\nversion = "0.1.0"\nedition = "2021"\n\n[dependencies]\nregex = "1"\nserde_json = "1"\n' >proj/Cargo.toml
printf 'fn main() { println!("{}", regex::Regex::new("a+").unwrap().is_match("caat")); }\n' >proj/src/main.rs
printf 'target\n' >proj/.gitignore
(cd proj && cargo generate-lockfile 2>&1 | tail -2 && git add -A && git -c user.email=lab@depot -c user.name=lab commit -qm one)

as() { local who=$1; shift; (cd /tmp/proj && $bf depot --config /tmp/$who.toml "$@"); }
op() { as op "$@"; }
alice() { as alice "$@"; }
serve() {
  $bf depot --config /tmp/op.toml serve >>serve.log 2>&1 &
  SERVE=$!
  for _ in $(seq 150); do op list --json >/dev/null 2>&1 && return; sleep 0.2; done
  fail "the coordinator did not come up"
}
api=http${DOCKER_HOST#tcp}
workvols() { curl -sf "$api/volumes" | grep -o '"Name":"depot-work-[^"]*"' | cut -d'"' -f4 | sort; }
await_work_volumes_gone() {
  for waited in $(seq 0 5 120); do
    [ -z "$(workvols)" ] && { echo "work volumes gone after $waited s"; return 0; }
    sleep 5
  done
  fail "work volumes still there after 120 s: [$(workvols | tr '\n' ' ')]"
}
keepvols() { curl -sf "$api/volumes" | grep -o '"Name":"depot-keep-[^"]*"' | cut -d'"' -f4 | sort; }
state() { alice status "$1" --json | sed 's/.*"state":"\([a-z_]*\)".*"trip":{.*/\1/'; }
num() { alice status "$1" --json | grep -o "\"$2\":[0-9]*" | head -1 | cut -d: -f2; }
dur() { echo $(( $(num "$1" finished_at_ms) - $(num "$1" started_at_ms) )); }
until_state() {
  for _ in $(seq $(( $3 * 2 ))); do [ "$(state "$1")" = "$2" ] && return; sleep 0.5; done
  alice status "$1" || true
  fail "passenger $1 never became $2 (it is $(state "$1"))"
}
submit() { alice submit --cpu 1 --memory 1GiB --platform arm64 --image rust --timeout 20m "$@"; }
finish() { alice wait "$1" --timeout 20m >/dev/null || { alice logs "$1" | tail -20; fail "passenger $1 did not succeed"; }; }
build='echo "cwd $(pwd) target $CARGO_TARGET_DIR"; ls -d /work/.depot 2>&1; cargo build --locked 2>&1 | tail -2'
cache_gone() {
  for _ in $(seq 600); do alice cache list | grep -q "$1" || return 0; sleep 1; done
  alice cache list; fail "cache key $1 never went away"
}

step "serve; doctor with the engine entry; doctor without it once a key exists"
serve
for _ in $(seq 60); do op buses --json | grep -q '"backend_healthy":true' && break; sleep 0.5; done
op buses
op cache list
$bf --config /tmp/op.toml doctor --depot 2>&1 | grep -i "cache" || echo "(no cache lines in doctor, as expected before any key exists)"

step "a keyed passenger makes its per-key named volume (cold start)"
echo "engine volumes before: [$(keepvols | tr '\n' ' ')]"
a1=$(submit --cache-key lab-k1 --idempotency-key a1 -- sh -c "$build")
finish "$a1"
alice status "$a1"
alice logs "$a1" | tail -5
d1=$(dur "$a1")
alice status "$a1" | grep -qx 'cache    cold' || fail "the first start was not cold"
alice cache list
vol=$(keepvols)
echo "engine volumes after: [$vol]"
[ "$(echo "$vol" | grep -c .)" -eq 1 ] || fail "expected one depot-keep volume"
alice cache status lab-k1 | grep -q "$vol" || fail "cache status does not name the engine's volume"
ok "a keyed passenger on lab-k1 took $d1 ms and left volume $vol"

step "a second passenger on the same key reuses it and is faster (warm start)"
a2=$(submit --cache-key lab-k1 --idempotency-key a2 -- sh -c "$build")
finish "$a2"
alice logs "$a2" | tail -5
d2=$(dur "$a2")
alice status "$a2" | grep -qx 'cache    warm' || fail "the second start was not warm"
[ "$(keepvols)" = "$vol" ] || fail "the second passenger made another volume"
[ "$d2" -lt "$d1" ] || fail "the warm passenger ($d2 ms) was not faster than the cold one ($d1 ms)"
alice list --limit 5
ok "same volume, cold $d1 ms then warm $d2 ms"

step "an unkeyed passenger gets no volume"
u=$(submit --idempotency-key u1 -- sh -c 'echo "keep key: [$DEPOT_KEEP_KEY]"; ls -d /work/.depot 2>&1 || true')
finish "$u"
alice logs "$u"
alice status "$u" | grep -q '^cache ' && fail "an unkeyed passenger shows a cache start"
[ "$(keepvols)" = "$vol" ] || fail "an unkeyed passenger changed the volumes"
[ "$(alice cache list | grep -c 'generation')" -eq 1 ] || fail "an unkeyed passenger made a cache key"
ok "no cache line, no new volume, no new key"
echo "unkeyed passenger's work volume right after it finished: [$(workvols | tr '\n' ' ')]"
alice status "$u" | grep '^reason' || true
await_work_volumes_gone

step "different keys run in parallel, the same key serialises"
nap='sh -c "sleep 15"'
e1=$(submit --cache-key lab-k2 --idempotency-key e1 -- sh -c 'sleep 15')
e2=$(submit --cache-key lab-k3 --idempotency-key e2 -- sh -c 'sleep 15')
s1=$(submit --cache-key lab-k4 --idempotency-key s1 -- sh -c 'sleep 15')
s2=$(submit --cache-key lab-k4 --idempotency-key s2 -- sh -c 'sleep 15')
for j in "$e1" "$e2" "$s1" "$s2"; do finish "$j"; done
for j in "$e1" "$e2" "$s1" "$s2"; do echo "$j started $(num "$j" started_at_ms) finished $(num "$j" finished_at_ms)"; done
[ "$(num "$e1" started_at_ms)" -lt "$(num "$e2" finished_at_ms)" ] && [ "$(num "$e2" started_at_ms)" -lt "$(num "$e1" finished_at_ms)" ] || fail "lab-k2 and lab-k3 did not overlap"
[ "$(num "$s2" started_at_ms)" -ge "$(num "$s1" finished_at_ms)" ] || [ "$(num "$s1" started_at_ms)" -ge "$(num "$s2" finished_at_ms)" ] || fail "two passengers of lab-k4 overlapped"
ok "lab-k2 and lab-k3 overlapped, the two lab-k4 passengers did not"

step "cache list and cache status"
alice cache list
alice cache status lab-k4
echo "engine volumes: [$(keepvols | tr '\n' ' ')]"
[ "$(keepvols | grep -c .)" -eq 4 ] || fail "expected four keyed volumes"

step "a merged pull request destroys its key: volume, rows, audit"
p1=$(submit --pr 78 --repo spdrman/busfactory --idempotency-key p78 -- sh -c "$build")
finish "$p1"
alice cache list
[ "$(keepvols | grep -c .)" -eq 5 ] || fail "expected a fifth volume"
alice cache drop --pr 78 --repo spdrman/busfactory --reason merged
cache_gone "PR #78"
[ "$(keepvols | grep -c .)" -eq 4 ] || fail "the merged key's volume is still on the engine: $(keepvols)"
op audit --since 1h | grep -E "cache_destroy" || fail "no destroy audit entries"
ok "PR 78: cache drop --reason merged removed its volume from the engine"

step "restart the coordinator in the middle of a destroy"
p2=$(submit --pr 77 --repo spdrman/busfactory --idempotency-key p77 -- sh -c 'sleep 600')
until_state "$p2" running 300
before=$(keepvols | grep -c .)
alice cache drop --pr 77 --repo spdrman/busfactory --reason merged
alice cache list | grep -q destroying && echo "(the key shows as destroying)"
kill -KILL $SERVE; wait $SERVE 2>/dev/null || true
echo "coordinator killed; the key is only in the journal now"
sleep 3
serve
echo "coordinator back"
cache_gone "PR #77"
until_state "$p2" cancelled 300
[ "$(keepvols | grep -c .)" -eq 4 ] || fail "after the restart the volume of PR 77 is still there: $(keepvols)"
op audit --since 1h | grep -E "cache_destroy"
ok "the restarted coordinator finished the destroy: passenger cancelled, volume gone, rows gone"

step "drop the rest by key"
for k in lab-k1 lab-k2 lab-k3 lab-k4; do alice cache drop "$k"; done
echo "engine volumes: [$(keepvols | tr '\n' ' ')]"
[ "$(keepvols | grep -c .)" -eq 0 ] || fail "volumes left"
alice cache list

step "doctor warns when keyed passengers exist and the bus has no engine entry"
a3=$(submit --cache-key lab-k9 --idempotency-key a9 -- true)
finish "$a3"
$bf --config /tmp/op.toml doctor --depot 2>&1 | grep -i "cache" || true
echo "--- the same fleet seen from a config without fleet.bus_engines"
$bf --config /tmp/noengine.toml doctor --depot 2>&1 | grep -i "cache-no-engine\|bus_engines" || fail "doctor did not warn about the missing engine entry"
alice cache drop lab-k9

step "a work volume left behind while the coordinator is killed is found and removed after the restart"
leftover=depot-work-01a2a1ff-0000-7000-8000-000000000001
foreign=depot-work-01a2a1ff-0000-7000-8000-000000000002
curl -sf -X POST -H 'Content-Type: application/json' "$api/volumes/create" \
  -d "{\"Name\":\"$leftover\",\"Labels\":{\"depot.work\":\"true\",\"depot.managed\":\"true\",\"depot.fleet\":\"local\"}}" >/dev/null
curl -sf -X POST -H 'Content-Type: application/json' "$api/volumes/create" \
  -d "{\"Name\":\"$foreign\",\"Labels\":{\"depot.work\":\"true\",\"depot.managed\":\"true\",\"depot.fleet\":\"another\"}}" >/dev/null
echo "work volumes before the kill: [$(workvols | tr '\n' ' ')]"
kill -KILL $SERVE
wait $SERVE || true
serve
echo "coordinator restarted after SIGKILL"
for waited in $(seq 0 5 120); do
  workvols | grep -q "^$leftover$" || break
  sleep 5
done
workvols | grep -q "^$leftover$" && fail "the leftover work volume was not swept after the restart"
workvols | grep -q "^$foreign$" || fail "a work volume of another fleet was removed"
echo "OK the restarted coordinator swept the leftover work volume after $waited s and left the other fleet's volume"
curl -sf -X DELETE "$api/volumes/$foreign"
await_work_volumes_gone
kill -TERM $SERVE
wait $SERVE || true
echo "INSIDE PASSED"
