# The experiments for #410, sourced by spike.sh. Each function is one question.
# check <box> PASS|FAIL|SEEN|INCONC <text>: PASS/FAIL is something depot depends on; SEEN is behaviour recorded
# for the ADR; INCONC means a precondition never happened, so the run says nothing either way.

GiB=1073741824
LONG=1200
WAIT=${DEPOT_LAB_WAIT:-240}          # seconds to allow any one state change; a loaded host can take over 100

check() { printf 'CHECK %-5s %s %s\n' "$1" "$2" "$3" | tee -a "$checks"; }

# passenger <name> [service create flags...] -- <sh -c script>
passenger() {
  local name=$1; shift
  local flags=()
  while [ "$1" != -- ]; do flags[${#flags[@]}]=$1; shift; done
  shift
  local err rc=0
  err=$(na service create --detach --quiet --name "$name" \
    --label depot.managed=true --label depot.fleet=lab \
    --mode replicated-passenger --replicas 1 --restart-condition none \
    --constraint node.labels.depot.enabled==true --init \
    ${flags[@]+"${flags[@]}"} "$PASSENGER_IMAGE" sh -c "$1" 2>&1 >/dev/null) || rc=$?
  [ $rc != 0 ] || return 0
  say "create $name failed: $err"
  # an error answer does not mean nothing was created
  na service inspect "$name" >/dev/null 2>&1 || return 1
  check AC4 SEEN "AMBIGUOUS CREATE: '$err' for $name, yet the service exists"
}
res() { echo "--reserve-cpu $1 --limit-cpu $1 --reserve-memory $2 --limit-memory $2"; }   # reserve = limit
on() { echo "--constraint node.labels.depot.lab==$1"; }

tasks() { na service ps -q --no-trunc "$1" 2>/dev/null; }
task() { tasks "$1" | head -n1; }
field() { na inspect --format "$2" "$(task "$1")" 2>/dev/null | tr -d '\r'; }
state() { field "$1" '{{.Status.State}}'; }
exit_code() { field "$1" '{{with .Status.ContainerStatus}}{{.ExitCode}}{{end}}'; }
bus_of() { local id; id=$(field "$1" '{{.NodeID}}'); [ -z "$id" ] || na node inspect --format '{{.Description.Hostname}}' "$id"; }
describe() {
  say "$1: state=$(state "$1") node=$(bus_of "$1") exit=$(exit_code "$1") tasks=$(tasks "$1" | wc -l | tr -d ' ')"
  say "$1: message='$(field "$1" '{{.Status.Message}}')' err='$(field "$1" '{{.Status.Err}}')'"
}
is() { [ "$(state "$1")" = "$2" ]; }
done_() { case $(state "$1") in complete|failed|rejected|shutdown|orphaned|remove) return 0 ;; esac; return 1; }
# need <service> <state> / need_done <service>: wait, and say INCONC when it never happens
need() {
  wait_until "$WAIT" is "$1" "$2" && return 0
  check "$CURRENT" INCONC "$1 never reached $2 in ${WAIT}s (now $(state "$1"), err '$(field "$1" '{{.Status.Err}}')')"
  return 1
}
need_done() {
  wait_until "$WAIT" done_ "$1" && return 0
  check "$CURRENT" INCONC "$1 did not finish in ${WAIT}s (now $(state "$1"))"
  return 1
}
# containers a service ever started on a bus (they stay until the service goes)
ran_on() { "$1" ps -a --filter "label=com.docker.swarm.service.name=$2" --format '{{.ID}} {{.Status}}'; }
running_on() { "$1" ps --filter "label=com.docker.swarm.service.name=$2" -q; }

# everything but the guards goes between experiments
reset_passengers() {
  local ids
  ids=$(na service ls --filter label=depot.managed=true -q 2>/dev/null) || return 0
  [ -z "$ids" ] || na service rm $ids >/dev/null 2>&1 || true
  wait_until "$WAIT" no_passenger_containers || say "warning: passenger containers still running"
}
no_passenger_containers() {
  local d names
  for d in na nb; do
    names=$($d ps --filter label=com.docker.swarm.service.name --format '{{.Label "com.docker.swarm.service.name"}}') || return 1
    ! printf '%s\n' "$names" | grep -v '^depot-guard-' | grep -q . || return 1
  done
}
swarm_back() { na node ls; }
buses_ready() { [ "$(na node ls --format '{{.Status}}' | grep -c Ready)" = 2 ]; }
# an experiment on a half-dead lab produces noise that looks like findings
lab_healthy() { wait_until 60 buses_ready && wait_until 60 no_passenger_containers; }

# host-wide load and pressure (/proc is not namespaced for these), then each bus's own cgroup
luggage() {
  say "host: $(dk exec "$BUS_B" sh -c 'cut -d" " -f1-3 /proc/loadavg; for f in cpu io memory; do echo "$f: $(tr "\n" " " </proc/pressure/$f)"; done' 2>&1 | tr '\n' '|')"
  local n
  for n in "$BUS_A" "$BUS_B"; do
    say "$n: $(dk exec "$n" sh -c 'cd /sys/fs/cgroup; echo "mem $(cat memory.current)/$(cat memory.max)"; tr "\n" " " <memory.events; echo; grep throttled cpu.stat | tr "\n" " "; echo; for f in cpu io memory; do echo "$f: $(head -n1 $f.pressure)"; done' 2>&1 | tr '\n' '|')"
  done
  local t0; t0=$(date +%s)
  na node ls >/dev/null 2>&1 || true
  say "one 'node ls' through the manager took $(( $(date +%s) - t0 ))s"
}

e00_versions_and_capacity() {
  show na info --format 'storage driver {{.Driver}}'
  show na version --format 'node engine {{.Server.Version}} api {{.Server.APIVersion}} (min {{.Server.MinAPIVersion}}) {{.Server.Os}}/{{.Server.Arch}}'
  show na info --format 'cgroup v{{.CgroupVersion}} driver {{.CgroupDriver}} kernel {{.KernelVersion}} init {{.InitBinary}}'
  local n cpus_a cpus_b
  for n in "$BUS_A" "$BUS_B"; do
    show na node inspect --format '{{.Description.Hostname}} NanoCPUs={{.Description.Resources.NanoCPUs}} MemoryBytes={{.Description.Resources.MemoryBytes}}' "$n"
  done
  cpus_a=$(na node inspect --format '{{.Description.Resources.NanoCPUs}}' "$BUS_A")
  cpus_b=$(na node inspect --format '{{.Description.Resources.NanoCPUs}}' "$BUS_B")
  if [ "$cpus_a" = 2000000000 ] && [ "$cpus_b" = 4000000000 ]; then check AC1 PASS "Swarm sees 2 and 4 CPUs through the affinity masks"
  else check AC1 FAIL "Swarm sees $cpus_a and $cpus_b NanoCPUs"; fi
  say "memory advertised by both buses is the outer host's, as expected for dind"
}

# A seat reservation-only guard per bus (spec 3.3): leaves 1 GiB schedulable on A and 2 GiB on B.
guard() { # bus-label hostname schedulable-bytes
  local total
  total=$(na node inspect --format '{{.Description.Resources.MemoryBytes}}' "$2")
  na service create --detach --quiet --name "depot-guard-$1" --label depot.guard=true \
    --constraint "node.labels.depot.lab==$1" --reserve-memory "$(( total - $3 ))" "$PASSENGER_IMAGE" sleep 2147483647 >/dev/null
}
e10_headroom_guard() {
  guard a "$BUS_A" $GiB
  guard b "$BUS_B" $(( 2 * GiB ))
  need depot-guard-a running && need depot-guard-b running || return 0
  passenger over-guard $(on a) $(res 0.25 1536M) -- true
  sleep 8; describe over-guard
  if is over-guard pending; then check AC17 PASS "a guard shrinks what Swarm will place on a node (1.5 GiB pends on the 1 GiB node)"
  else check AC17 FAIL "1.5 GiB was placed on a bus the guard should have limited to 1 GiB ($(state over-guard))"; fi
  show na stats --no-stream --format '{{.Name}} mem={{.MemUsage}}'
}

e20_saturation_then_release() {
  passenger s1 $(res 2 256M) -- 'sleep 45'
  passenger s2 $(res 2 256M) -- "sleep $LONG"
  passenger s3 $(res 2 256M) -- "sleep $LONG"
  need s1 running && need s2 running && need s3 running || return 0
  local placed; placed=$(for s in s1 s2 s3; do bus_of $s; done | sort | uniq -c | tr -s ' ' | tr '\n' ';')
  say "placement: $placed"
  case $placed in *"1 $BUS_A"*"2 $BUS_B"*) check AC1 PASS "three 2-CPU passengers: one on A, two on B, nothing pinned" ;;
    *) check AC1 FAIL "unexpected placement: $placed" ;; esac
  passenger s4 $(res 2 256M) -- 'echo ran'
  sleep 8; describe s4
  local first; first=$(task s4)
  if is s4 pending; then check AC1 PASS "the fourth passenger stays pending (no overcommit)"; else check AC1 FAIL "fourth passenger is $(state s4)"; fi
  check AC3 SEEN "temporarily full reads: '$(field s4 '{{.Status.Err}}')'"
  need_done s1 && need s4 complete || return 0
  if [ "$(task s4)" = "$first" ]; then
    check AC2 PASS "after s1 finished (service NOT removed) the same task ran, no resubmission"
  else check AC2 FAIL "s4 is $(state s4), task changed: $first -> $(task s4)"; fi
  describe s4
  # same again, with capacity freed by removing a service instead
  passenger s5 $(res 2 256M) -- "sleep $LONG"; need s5 running || return 0
  passenger s6 $(res 4 256M) -- 'echo ran'; sleep 5; describe s6
  show na service rm s2 s3 s5
  need s6 complete || return 0
  check AC2 PASS "removing services also releases seat_reservations"
}

e30_never_fits() {
  passenger too-many-cpus $(res 8 128M) -- true
  passenger too-much-mem $(res 1 64G) -- true
  passenger over-guards $(res 1 3G) -- true
  passenger bad-label --constraint node.labels.depot.nope==true $(res 1 128M) -- true
  passenger bad-arch --constraint node.platform.arch==aarch64 $(res 1 128M) -- true
  passenger mixed $(on a) $(res 3 128M) -- true
  sleep 12
  local s
  for s in too-many-cpus too-much-mem over-guards bad-label bad-arch mixed; do
    describe $s
    check AC3 SEEN "$s: $(state $s) '$(field $s '{{.Status.Err}}')'"
  done
  local ran=; for s in too-many-cpus too-much-mem over-guards; do ran="$ran$(ran_on na $s)$(ran_on nb $s)"; done
  if [ -z "$ran" ]; then check AC3 PASS "oversized passengers never started a container"; else check AC3 FAIL "an oversized passenger ran: $ran"; fi
}

e40_limits() {
  passenger limits $(res 0.5 128M) --limit-pids 64 $(on b) -- '
    cd /sys/fs/cgroup
    for f in cpu.max memory.max memory.swap.max pids.max; do echo "$f=$(cat $f)"; done
    echo "pid1=$(cat /proc/1/comm)"
    for i in 1 2 3 4; do timeout 10 sh -c "while :; do :; done" & done; wait
    grep -E "usage_usec|nr_throttled|throttled_usec" cpu.stat
    n=0; while [ $n -lt 100 ]; do sleep 20 2>/dev/null & n=$((n+1)); done; echo "pids.events $(cat pids.events)"'
  need_done limits || return 0; describe limits
  show na service logs --raw limits
  local logs; logs=$(na service logs --raw limits 2>&1)
  case $logs in *"cpu.max=50000 100000"*) check AC4 PASS "CPU quota is the limit (50000/100000)" ;; *) check AC4 FAIL "no 0.5 CPU quota in cgroup" ;; esac
  case $logs in *"memory.max=134217728"*) check AC4 PASS "memory.max is the limit" ;; *) check AC4 FAIL "memory.max is not 128 MiB" ;; esac
  case $logs in *"pids.max=64"*) check AC4 PASS "PID limit applied" ;; *) check AC4 FAIL "PID limit missing" ;; esac
  local used; used=$(printf '%s\n' "$logs" | awk '$1 == "usage_usec" { print $2 }')
  check AC4 SEEN "4 busy loops for 10 s under 0.5 CPU used ${used:-?} usec (5 s expected)"
  check AC4 SEEN "swap: $(printf '%s\n' "$logs" | grep memory.swap.max || true) (0 means no swap beyond the limit)"
  local help; help=$(na service create --help)   # not piped into grep -q: pipefail would see the SIGPIPE
  if ! grep -q -- '--memory-swap ' <<<"$help"; then
    check AC4 SEEN "this engine's service create cannot bound swap"; return 0
  fi
  passenger noswap $(res 0.5 128M) --memory-swap 0 $(on b) -- 'echo "memory.swap.max=$(cat /sys/fs/cgroup/memory.swap.max)"'
  need_done noswap || return 0
  local swap; swap=$(na service logs --raw noswap 2>&1 | grep memory.swap.max || true)
  case $swap in memory.swap.max=0) check AC4 PASS "--memory-swap 0 gives a passenger no swap" ;; *) check AC4 FAIL "--memory-swap 0 left '$swap' ($(state noswap))" ;; esac
}

# The same passenger through bollard (build-probe.sh first). The probe joins the manager's network namespace, so
# the nested API never has to listen anywhere but loopback.
e45_bollard() {
  dk volume inspect "$PROBE_VOLUME" >/dev/null 2>&1 || { check AC5 INCONC "bollard probe not built (build-probe.sh)"; return 0; }
  na info >/dev/null 2>&1 || { check AC5 INCONC "the manager is not answering"; return 0; }
  if show_status dk run --rm --platform "$PLATFORM" --network "container:$BUS_A" --memory 256m --memory-swap 256m --cpus 0.5 \
      -v "$PROBE_VOLUME:/probe:ro" "${DEPOT_LAB_RUST_IMAGE:-rust:1.89-bookworm}" /probe/target/debug/bollard-probe "$PASSENGER_IMAGE"
  then check AC5 PASS "bollard created, watched, read and removed a replicated passenger with seat_reservations"
  else check AC5 FAIL "bollard probe failed"; fi
}

e50_exit_oom() {
  passenger ok $(res 0.5 64M) $(on b) -- 'exit 0'
  passenger rc7 $(res 0.5 64M) $(on b) -- 'exit 7'
  passenger oom $(res 0.5 64M) $(on b) -- 'echo start; exec tail /dev/zero'
  passenger oom-child $(res 0.5 64M) $(on b) -- 'tail /dev/zero; echo "child exit $?"; cat /sys/fs/cgroup/memory.events; exit 3'
  local s; for s in ok rc7 oom oom-child; do need_done $s || return 0; describe $s; done
  [ "$(state ok)/$(exit_code ok)" = complete/0 ] && check AC4 PASS "exit 0 is complete/0" || check AC4 FAIL "exit 0 reads $(state ok)/$(exit_code ok)"
  [ "$(state rc7)/$(exit_code rc7)" = failed/7 ] && check AC4 PASS "exit 7 is failed/7" || check AC4 FAIL "exit 7 reads $(state rc7)/$(exit_code rc7)"
  check AC4 SEEN "OOM of the main process, manager view: $(state oom)/$(exit_code oom) '$(field oom '{{.Status.Err}}')'"
  local cid; cid=$(field oom '{{with .Status.ContainerStatus}}{{.ContainerID}}{{end}}')
  check AC4 SEEN "OOM flag is only on the bus: OOMKilled=$(nb inspect --format '{{.State.OOMKilled}}' "$cid" 2>&1)"
  show na service logs --raw oom-child
  check AC4 SEEN "OOM of a child with the parent surviving: $(state oom-child)/$(exit_code oom-child), $(na service logs --raw oom-child 2>&1 | grep '^oom_kill ' || echo 'no oom_kill line')"
  sleep 20
  for s in rc7 oom; do
    [ "$(tasks $s | wc -l | tr -d ' ')" = 1 ] && check AC4 PASS "$s: failed once, not restarted (one task after 20 s)" || check AC4 FAIL "$s was run again: $(tasks $s | wc -l) tasks"
  done
}

e55_pending_causes_network_secrets() {
  na service create --detach --quiet --name no-image --label depot.managed=true --mode replicated-passenger --restart-condition none --no-resolve-image "$REG_ADDR/depot-lab/passenger@sha256:$(printf '%064d' 0)" true >/dev/null
  sleep 30; describe no-image
  [ -n "$(state no-image)" ] || { check AC3 INCONC "no task for the missing-image service"; return 0; }
  check AC3 SEEN "missing image: $(state no-image) '$(field no-image '{{.Status.Err}}')'"
  show na service ps --no-trunc no-image

  printf 'lab-only-value' | na_stdin secret create bf-lab-secret - >/dev/null
  passenger net $(res 0.5 64M) $(on b) --secret bf-lab-secret -- "ip -4 addr show | grep inet; wget -T 5 -qO- http://$REG_ADDR/v2/ && echo ' reached-lab-address'; ls -l /run/secrets/; wc -c </run/secrets/bf-lab-secret; sleep 5"
  need_done net || return 0; describe net
  show na service logs --raw net
  check AC4 SEEN "passenger with no --network: $(na service logs --raw net 2>&1 | grep -c reached-lab-address) successful call(s) to an address outside the bus (the coordinator's case)"
  na service rm net >/dev/null; sleep 3
  show na secret rm bf-lab-secret
}
na_stdin() { dk exec -i "$BUS_A" docker "$@"; }

e60_logs_and_removal() {
  passenger logs $(res 0.5 64M) $(on b) -- 'echo to-stdout; echo to-stderr >&2; sleep 15; echo last-line'
  need logs running || return 0; sleep 3
  say "while running, from the manager:"; show na service logs --timestamps logs
  need_done logs || return 0
  say "after completion:"; show na service logs logs
  grep -q last-line <<<"$(na service logs --raw logs 2>&1)" && check AC4 PASS "manager reads a bus task's full logs after completion, before removal" || check AC4 FAIL "logs incomplete before removal"
  show na service ls
  check AC4 SEEN "finished container kept on the bus until removal: $(ran_on nb logs)"
  show na service rm logs
  show na service logs logs
  sleep 5
  na service logs logs >/dev/null 2>&1 && check AC4 FAIL "logs still readable after rm" || check AC4 PASS "service rm drops the logs, so depot has to collect them first"
  check AC4 SEEN "bus containers 5 s after rm: '$(ran_on nb logs)'"
  passenger flood $(res 0.5 64M) $(on b) --log-driver json-file --log-opt max-size=64k --log-opt max-file=2 -- 'i=0; while [ $i -lt 20000 ]; do echo "line $i padding-padding-padding"; i=$((i+1)); done'
  need_done flood || return 0
  check AC4 SEEN "with 2x64k rotation, 20000 lines read back as $(na service logs --raw flood 2>/dev/null | wc -l | tr -d ' '), first: $(na service logs --raw flood 2>/dev/null | head -n1)"
}

bus_now() { dk exec "$BUS_B" date +%s; }
# nanosecond time of the first <action> event of a service's container, from a saved event list
event_at() { awk -v s="$2" -v a="$3" '$2 == a && $3 == s { print $1; exit }' <<<"$1"; }

e70_cancel() {
  passenger hold $(res 4 128M) $(on b) -- "sleep $LONG"; need hold running || return 0
  passenger queued $(res 4 128M) $(on b) -- 'echo should-never-run'; need queued pending || return 0
  show na service rm queued
  show na service rm hold
  wait_until "$WAIT" no_passenger_containers || { check AC4 INCONC "'hold' was still there ${WAIT}s after rm"; return 0; }
  sleep 10
  [ -z "$(ran_on nb queued)" ] && check AC4 PASS "removing a pending passenger means it never runs" || check AC4 FAIL "cancelled pending passenger ran"

  # does updating a passenger service run it again? if so depot must never update one
  passenger updated $(res 0.5 64M) $(on b) -- 'sleep 3'
  need_done updated || return 0
  show na service update --detach --label-add depot.touched=true updated
  sleep 20
  check AC4 SEEN "after a label-only update of a finished passenger, containers it has started: $(ran_on nb updated | wc -l | tr -d ' ')"
  na service rm updated >/dev/null
  wait_until "$WAIT" no_passenger_containers || { check AC4 INCONC "'updated' was still there after rm"; return 0; }

  # a passenger that ignores SIGTERM: is its seat reservation given away before its container is gone, and can the
  # manager still say anything about it after the service is removed? Judged from the bus's own event
  # times, so slow commands from here cannot change the answer.
  passenger stubborn $(res 4 128M) $(on b) --stop-grace-period 30s -- 'trap "echo got-term" TERM; while :; do sleep 1; done'
  need stubborn running || return 0
  passenger next $(res 4 128M) $(on b) -- 'sleep 5'
  need next pending || return 0
  local tid since seen i; tid=$(task stubborn); since=$(bus_now)
  show na service rm stubborn
  for i in $(seq 1 60); do
    if seen=$(na inspect --format '{{.Status.State}} desired={{.DesiredState}}' "$tid" 2>&1); then
      say "bus time $(bus_now): removed task's record: $seen; its container: '$(running_on nb stubborn)'"
    else
      say "bus time $(bus_now): removed task's record is gone ($seen); its container: '$(running_on nb stubborn)'"; break
    fi
    sleep 3
  done
  need_done next || return 0
  local events die start sig
  events=$(nb events --since "$since" --until "$(bus_now)" --filter type=container \
    --filter event=kill --filter event=die --filter event=start \
    --format '{{.TimeNano}} {{.Action}} {{index .Actor.Attributes "com.docker.swarm.service.name"}} {{index .Actor.Attributes "signal"}}')
  say "bus events:"; printf '%s\n' "$events"
  sig=$(event_at "$events" stubborn kill); die=$(event_at "$events" stubborn die); start=$(event_at "$events" next start)
  if [ -z "$die" ] || [ -z "$start" ]; then check AC4 INCONC "no die/start events to compare"; return 0; fi
  [ -z "$sig" ] || check AC4 SEEN "removed container died $(( (die - sig) / 1000000000 ))s after its first signal (grace 30s)"
  if [ "$start" -ge "$die" ]; then check AC4 PASS "the next passenger started only after the removed container died ($(( (start - die) / 1000000000 ))s after)"
  else check AC4 FAIL "OVERCOMMIT: the next passenger started $(( (die - start) / 1000000000 ))s before the removed container died"; fi
}

# restart a bus; when the outer daemon itself cannot do it, that says nothing about Swarm
restart_bus() {
  if ! show_status dk restart -t 30 "$1"; then
    check "$CURRENT" INCONC "the outer daemon could not restart $1"; luggage; return 1
  fi
  arm_ttl "$1"
}
show_status() { say "\$ $*"; "$@" 2>&1; }

e80_manager_restart() {
  passenger long $(res 1 128M) $(on b) -- 'echo begin; sleep 120; echo end'
  passenger short $(res 1 128M) $(on b) -- 'echo begin; sleep 45; echo end; exit 5'
  passenger waiting $(res 8 128M) -- true
  need long running && need short running && need waiting pending || return 0
  local l s w; l=$(task long); s=$(task short); w=$(task waiting)
  restart_bus "$BUS_A" || return 0
  if ! wait_until "$WAIT" swarm_back; then
    if na info >/dev/null 2>&1; then check AC4 FAIL "manager daemon is up but swarm is not: $(na info --format '{{.Swarm.LocalNodeState}} {{.Swarm.Error}}')"
    else check AC4 INCONC "manager daemon did not answer within ${WAIT}s of the restart"; fi
    fleet_observation; return 0
  fi
  wait_until "$WAIT" buses_ready || { check AC4 INCONC "buses not both Ready after the restart"; return 0; }
  need_done long && need_done short || return 0
  describe long; describe short; describe waiting
  [ "$(task long)" = "$l" ] && [ "$(task short)" = "$s" ] && [ "$(task waiting)" = "$w" ] \
    && check AC4 PASS "manager restart keeps services and task ids" || check AC4 FAIL "task ids changed across a manager restart"
  [ "$(state long)" = complete ] && [ "$(exit_code short)" = 5 ] && check AC4 PASS "outcomes of bus tasks are right after the restart" || check AC4 FAIL "long=$(state long) short=$(state short)/$(exit_code short)"
  [ "$(ran_on nb long | wc -l | tr -d ' ')" = 1 ] && [ "$(ran_on nb short | wc -l | tr -d ' ')" = 1 ] && check AC4 PASS "nothing ran twice" || check AC4 FAIL "duplicate containers after restart"
  show na service logs --raw short

  say "manager unreachable (paused) while a task finishes"
  passenger away $(res 1 128M) $(on b) -- 'echo begin; sleep 20; echo end'
  need away running || return 0
  local a; a=$(task away)
  show_status dk pause "$BUS_A" || { check AC4 INCONC "could not pause the manager"; return 0; }
  sleep 60
  say "bus view during the outage: $(ran_on nb away)"
  show dk unpause "$BUS_A"
  wait_until "$WAIT" buses_ready || { check AC4 INCONC "buses not both Ready after the outage"; return 0; }
  need_done away || return 0; describe away
  [ "$(task away)" = "$a" ] && [ "$(state away)" = complete ] && [ "$(ran_on nb away | wc -l | tr -d ' ')" = 1 ] \
    && check AC4 PASS "a task that finished during a manager outage is reported complete, once" || check AC4 FAIL "after outage: $(state away), $(tasks away | wc -l) tasks"
}

# run an unpinned passenger on B while leaving A free for a replacement: fill A, submit, empty A again
unpinned_on_b() { # name seconds
  passenger filler $(res 2 128M) $(on a) -- "sleep $LONG"; need filler running || return 1
  passenger "$1" $(res 1 128M) -- "sleep $2"; need "$1" running || return 1
  na service rm filler >/dev/null; sleep 20
  [ "$(bus_of "$1")" = "$BUS_B" ] || { check "$CURRENT" INCONC "'$1' landed on $(bus_of "$1"), not B"; return 1; }
}
# the invariant: Swarm never starts a second run of a passenger on its own
ran_once() { # name occasion
  local n_tasks n_a n_b
  show na service ps --no-trunc "$1"
  n_tasks=$(tasks "$1" | wc -l | tr -d ' '); n_a=$(ran_on na "$1" | grep -c . || true); n_b=$(ran_on nb "$1" 2>/dev/null | grep -c . || true)
  if [ "$n_tasks" = 1 ] && [ $(( n_a + n_b )) -le 1 ]; then check AC4 PASS "$2: one task, no second run (state $(state "$1"))"
  else check AC4 FAIL "$2: $n_tasks task(s), containers A=$n_a B=$n_b"; fi
}
bus_down() { [ "$(na node inspect --format '{{.Status.State}}' "$BUS_B")" = down ]; }

e85_bus_loss() {
  unpinned_on_b lost 600 || return 0
  show_status dk pause "$BUS_B" || { check AC4 INCONC "could not pause the bus"; return 0; }
  if wait_until "$WAIT" bus_down; then
    sleep 30; describe lost
    # B cannot be asked while paused: A and the task list are what a replacement would show up in
    local n; n=$(tasks lost | wc -l | tr -d ' ')
    show na service ps --no-trunc lost
    if [ "$n" = 1 ] && [ -z "$(ran_on na lost)" ]; then check AC4 PASS "bus unreachable: no replacement (state $(state lost))"
    else check AC4 FAIL "bus unreachable: $n task(s), on A: '$(ran_on na lost)'"; fi
  else check AC4 INCONC "the manager never marked the paused bus down"; fi
  show dk unpause "$BUS_B"
  wait_until "$WAIT" buses_ready || { check AC4 INCONC "bus did not come back"; return 0; }
  sleep 30
  ran_once lost "bus back"
  reset_passengers
  lab_healthy || { check AC4 INCONC "lab not clean before the bus restart"; return 0; }

  say "bus daemon restart under a running passenger"
  unpinned_on_b dies 600 || return 0
  restart_bus "$BUS_B" || return 0
  wait_until "$WAIT" buses_ready || { check AC4 INCONC "bus not Ready after its restart"; return 0; }
  sleep 30; describe dies
  ran_once dies "bus restart"
}
