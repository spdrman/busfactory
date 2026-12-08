# The experiments for #410, sourced by spike.sh. Each function is one question.
# check <box> PASS|FAIL|SEEN <text>: PASS/FAIL is something devq depends on; SEEN is behaviour recorded for the ADR.

GiB=1073741824
LONG=600

check() { printf 'CHECK %-5s %s %s\n' "$1" "$2" "$3" | tee -a "$checks"; }

# job <name> [service create flags...] -- <sh -c script>
job() {
  local name=$1; shift
  local flags=()
  while [ "$1" != -- ]; do flags[${#flags[@]}]=$1; shift; done
  shift
  na service create --detach --quiet --name "$name" \
    --label devq.managed=true --label devq.pool=lab \
    --mode replicated-job --replicas 1 --restart-condition none \
    --constraint node.labels.devq.enabled==true --init \
    ${flags[@]+"${flags[@]}"} "$JOB_IMAGE" sh -c "$1" >/dev/null
}
res() { echo "--reserve-cpu $1 --limit-cpu $1 --reserve-memory $2 --limit-memory $2"; }   # reserve = limit
on() { echo "--constraint node.labels.devq.lab==$1"; }

tasks() { na service ps -q --no-trunc "$1" 2>/dev/null; }
task() { tasks "$1" | head -n1; }
field() { na inspect --format "$2" "$(task "$1")" 2>/dev/null | tr -d '\r'; }
state() { field "$1" '{{.Status.State}}'; }
exit_code() { field "$1" '{{with .Status.ContainerStatus}}{{.ExitCode}}{{end}}'; }
node_of() { local id; id=$(field "$1" '{{.NodeID}}'); [ -z "$id" ] || na node inspect --format '{{.Description.Hostname}}' "$id"; }
describe() {
  say "$1: state=$(state "$1") node=$(node_of "$1") exit=$(exit_code "$1") tasks=$(tasks "$1" | wc -l | tr -d ' ')"
  say "$1: message='$(field "$1" '{{.Status.Message}}')' err='$(field "$1" '{{.Status.Err}}')'"
}
is() { [ "$(state "$1")" = "$2" ]; }
done_() { case $(state "$1") in complete|failed|rejected|shutdown|orphaned|remove) return 0 ;; esac; return 1; }
await() { wait_until "${3:-60}" is "$1" "$2" || { say "$1 never reached $2 (now $(state "$1"))"; return 1; }; }
await_done() { wait_until "${2:-60}" done_ "$1" || { say "$1 did not finish (now $(state "$1"))"; return 1; }; }
# containers a service ever started on a node (they stay until the service goes)
ran_on() { "$1" ps -a --filter "label=com.docker.swarm.service.name=$2" --format '{{.ID}} {{.Status}}'; }
running_on() { "$1" ps --filter "label=com.docker.swarm.service.name=$2" -q; }

# everything but the guards goes between experiments
reset_jobs() {
  local ids
  ids=$(na service ls --filter label=devq.managed=true -q 2>/dev/null) || return 0
  [ -z "$ids" ] || na service rm $ids >/dev/null 2>&1 || true
  wait_until 60 no_job_containers || say "warning: job containers still running"
}
no_job_containers() {
  local d
  for d in na nb; do
    ! $d ps --filter label=com.docker.swarm.service.name --format '{{.Label "com.docker.swarm.service.name"}}' 2>/dev/null | grep -qv '^devq-guard-' || return 1
  done
}

e00_versions_and_capacity() {
  show na version --format 'node engine {{.Server.Version}} api {{.Server.APIVersion}} (min {{.Server.MinAPIVersion}}) {{.Server.Os}}/{{.Server.Arch}}'
  show na info --format 'cgroup v{{.CgroupVersion}} driver {{.CgroupDriver}} kernel {{.KernelVersion}} init {{.InitBinary}}'
  local n cpus_a cpus_b
  for n in "$NODE_A" "$NODE_B"; do
    show na node inspect --format '{{.Description.Hostname}} NanoCPUs={{.Description.Resources.NanoCPUs}} MemoryBytes={{.Description.Resources.MemoryBytes}}' "$n"
  done
  cpus_a=$(na node inspect --format '{{.Description.Resources.NanoCPUs}}' "$NODE_A")
  cpus_b=$(na node inspect --format '{{.Description.Resources.NanoCPUs}}' "$NODE_B")
  if [ "$cpus_a" = 2000000000 ] && [ "$cpus_b" = 4000000000 ]; then check AC1 PASS "Swarm sees 2 and 4 CPUs through the affinity masks"
  else check AC1 FAIL "Swarm sees $cpus_a and $cpus_b NanoCPUs"; fi
  say "memory advertised by both nodes is the outer host's, as expected for dind"
}

# A reservation-only guard per node (spec 3.3): leaves 1 GiB schedulable on A and 2 GiB on B.
guard() { # node-label hostname schedulable-bytes
  local total
  total=$(na node inspect --format '{{.Description.Resources.MemoryBytes}}' "$2")
  na service create --detach --quiet --name "devq-guard-$1" --label devq.guard=true \
    --constraint "node.labels.devq.lab==$1" --reserve-memory "$(( total - $3 ))" "$JOB_IMAGE" sleep 2147483647 >/dev/null
}
e10_headroom_guard() {
  guard a "$NODE_A" $GiB
  guard b "$NODE_B" $(( 2 * GiB ))
  await devq-guard-a running && await devq-guard-b running || { check AC17 FAIL "guards did not start"; return 1; }
  job over-guard $(on a) $(res 0.25 1536M) -- true
  sleep 8; describe over-guard
  if is over-guard pending; then check AC17 PASS "a guard shrinks what Swarm will place on a node (1.5 GiB pends on the 1 GiB node)"
  else check AC17 FAIL "1.5 GiB was placed on a node the guard should have limited to 1 GiB ($(state over-guard))"; fi
  show na stats --no-stream --format '{{.Name}} mem={{.MemUsage}}'
}

e20_saturation_then_release() {
  job s1 $(res 2 256M) -- 'sleep 45'
  job s2 $(res 2 256M) -- "sleep $LONG"
  job s3 $(res 2 256M) -- "sleep $LONG"
  await s1 running; await s2 running; await s3 running
  local placed; placed=$(for s in s1 s2 s3; do node_of $s; done | sort | uniq -c | tr -s ' ' | tr '\n' ';')
  say "placement: $placed"
  case $placed in *"1 $NODE_A"*"2 $NODE_B"*) check AC1 PASS "three 2-CPU jobs: one on A, two on B, nothing pinned" ;;
    *) check AC1 FAIL "unexpected placement: $placed" ;; esac
  job s4 $(res 2 256M) -- 'echo ran'
  sleep 8; describe s4
  local first; first=$(task s4)
  if is s4 pending; then check AC1 PASS "the fourth job stays pending (no overcommit)"; else check AC1 FAIL "fourth job is $(state s4)"; fi
  check AC3 SEEN "temporarily full reads: '$(field s4 '{{.Status.Err}}')'"
  await_done s1 90
  if await s4 complete 60 && [ "$(task s4)" = "$first" ]; then
    check AC2 PASS "after s1 finished (service NOT removed) the same task ran, no resubmission"
  else check AC2 FAIL "s4 is $(state s4), task changed: $first -> $(task s4)"; fi
  describe s4
  # same again, with capacity freed by removing a service instead
  job s5 $(res 2 256M) -- "sleep $LONG"; await s5 running
  job s6 $(res 4 256M) -- 'echo ran'; sleep 5; describe s6
  show na service rm s2 s3 s5
  if await s6 complete 60; then check AC2 PASS "removing services also releases reservations"; else check AC2 FAIL "s6 still $(state s6)"; fi
}

e30_never_fits() {
  job too-many-cpus $(res 8 128M) -- true
  job too-much-mem $(res 1 64G) -- true
  job over-guards $(res 1 3G) -- true
  job bad-label --constraint node.labels.devq.nope==true $(res 1 128M) -- true
  job bad-arch --constraint node.platform.arch==aarch64 $(res 1 128M) -- true
  job mixed $(on a) $(res 3 128M) -- true
  sleep 12
  local s
  for s in too-many-cpus too-much-mem over-guards bad-label bad-arch mixed; do
    describe $s
    check AC3 SEEN "$s: $(state $s) '$(field $s '{{.Status.Err}}')'"
  done
  local ran=; for s in too-many-cpus too-much-mem over-guards; do ran="$ran$(ran_on na $s)$(ran_on nb $s)"; done
  if [ -z "$ran" ]; then check AC3 PASS "oversized jobs never started a container"; else check AC3 FAIL "an oversized job ran: $ran"; fi
}

e40_limits() {
  job limits $(res 0.5 128M) --limit-pids 64 $(on b) -- '
    cd /sys/fs/cgroup
    for f in cpu.max memory.max memory.swap.max pids.max; do echo "$f=$(cat $f)"; done
    echo "pid1=$(cat /proc/1/comm)"
    for i in 1 2 3 4; do timeout 10 sh -c "while :; do :; done" & done; wait
    grep -E "usage_usec|nr_throttled|throttled_usec" cpu.stat
    n=0; while [ $n -lt 100 ]; do sleep 20 2>/dev/null & n=$((n+1)); done; echo "pids.events $(cat pids.events)"'
  await_done limits 90; describe limits
  show na service logs --raw limits
  local logs; logs=$(na service logs --raw limits 2>&1)
  case $logs in *"cpu.max=50000 100000"*) check AC4 PASS "CPU quota is the limit (50000/100000)" ;; *) check AC4 FAIL "no 0.5 CPU quota in cgroup" ;; esac
  case $logs in *"memory.max=134217728"*) check AC4 PASS "memory.max is the limit" ;; *) check AC4 FAIL "memory.max is not 128 MiB" ;; esac
  case $logs in *"pids.max=64"*) check AC4 PASS "PID limit applied" ;; *) check AC4 FAIL "PID limit missing" ;; esac
  local used; used=$(printf '%s\n' "$logs" | awk '$1 == "usage_usec" { print $2 }')
  check AC4 SEEN "4 busy loops for 10 s under 0.5 CPU used ${used:-?} usec (5 s expected)"
  check AC4 SEEN "swap: $(printf '%s\n' "$logs" | grep memory.swap.max || true) (0 means no swap beyond the limit)"
  say "service create flags about swap on this engine:"
  na service create --help | grep -i swap || say "(none)"
}

e50_exit_oom() {
  job ok $(res 0.5 64M) $(on b) -- 'exit 0'
  job rc7 $(res 0.5 64M) $(on b) -- 'exit 7'
  job oom $(res 0.5 64M) $(on b) -- 'echo start; exec tail /dev/zero'
  job oom-child $(res 0.5 64M) $(on b) -- 'tail /dev/zero; echo "child exit $?"; cat /sys/fs/cgroup/memory.events; exit 3'
  local s; for s in ok rc7 oom oom-child; do await_done $s 120; describe $s; done
  [ "$(state ok)/$(exit_code ok)" = complete/0 ] && check AC4 PASS "exit 0 is complete/0" || check AC4 FAIL "exit 0 reads $(state ok)/$(exit_code ok)"
  [ "$(state rc7)/$(exit_code rc7)" = failed/7 ] && check AC4 PASS "exit 7 is failed/7" || check AC4 FAIL "exit 7 reads $(state rc7)/$(exit_code rc7)"
  check AC4 SEEN "OOM of the main process, manager view: $(state oom)/$(exit_code oom) '$(field oom '{{.Status.Err}}')'"
  local cid; cid=$(field oom '{{with .Status.ContainerStatus}}{{.ContainerID}}{{end}}')
  check AC4 SEEN "OOM flag is only on the worker: OOMKilled=$(nb inspect --format '{{.State.OOMKilled}}' "$cid" 2>&1)"
  show na service logs --raw oom-child
  check AC4 SEEN "OOM of a child with the parent surviving: $(state oom-child)/$(exit_code oom-child), $(na service logs --raw oom-child 2>&1 | grep '^oom_kill ' || echo 'no oom_kill line')"
  sleep 20
  for s in rc7 oom; do
    [ "$(tasks $s | wc -l | tr -d ' ')" = 1 ] && check AC4 PASS "$s: failed once, not restarted (one task after 20 s)" || check AC4 FAIL "$s was run again: $(tasks $s | wc -l) tasks"
  done
}

e60_logs_and_removal() {
  job logs $(res 0.5 64M) $(on b) -- 'echo to-stdout; echo to-stderr >&2; sleep 15; echo last-line'
  await logs running; sleep 3
  say "while running, from the manager:"; show na service logs --timestamps logs
  await_done logs 60
  say "after completion:"; show na service logs logs
  na service logs --raw logs 2>&1 | grep -q last-line && check AC4 PASS "manager reads a worker task's full logs after completion, before removal" || check AC4 FAIL "logs incomplete before removal"
  show na service ls
  check AC4 SEEN "finished container kept on the worker until removal: $(ran_on nb logs)"
  show na service rm logs
  show na service logs logs
  sleep 5
  na service logs logs >/dev/null 2>&1 && check AC4 FAIL "logs still readable after rm" || check AC4 PASS "service rm drops the logs, so devq has to collect them first"
  check AC4 SEEN "worker containers 5 s after rm: '$(ran_on nb logs)'"
  job flood $(res 0.5 64M) $(on b) --log-driver json-file --log-opt max-size=64k --log-opt max-file=2 -- 'i=0; while [ $i -lt 20000 ]; do echo "line $i padding-padding-padding"; i=$((i+1)); done'
  await_done flood 90
  check AC4 SEEN "with 2x64k rotation, 20000 lines read back as $(na service logs --raw flood 2>/dev/null | wc -l | tr -d ' '), first: $(na service logs --raw flood 2>/dev/null | head -n1)"
}

e70_cancel() {
  job hold $(res 4 128M) $(on b) -- "sleep $LONG"; await hold running
  job queued $(res 4 128M) $(on b) -- 'echo should-never-run'; sleep 5
  show na service rm queued
  show na service rm hold
  sleep 10
  [ -z "$(ran_on nb queued)" ] && check AC4 PASS "removing a pending job means it never runs" || check AC4 FAIL "cancelled pending job ran"

  # does updating a job service run it again? if so devq must never update one
  job updated $(res 0.5 64M) $(on b) -- 'sleep 3'
  await_done updated 60
  show na service update --detach --label-add devq.touched=true updated
  sleep 10
  check AC4 SEEN "after a label-only update of a finished job, containers it has started: $(ran_on nb updated | wc -l | tr -d ' ')"
  job zeroed $(res 0.5 64M) $(on b) -- "sleep $LONG"; await zeroed running
  say "can an update stop a job while keeping its record?"
  show na service update --detach --replicas 0 zeroed
  sleep 5; describe zeroed
  check AC4 SEEN "update --replicas 0 on a running job: state $(state zeroed), running containers: $(running_on nb zeroed | wc -l | tr -d ' ')"
  na service rm updated zeroed >/dev/null; sleep 12

  # a job that ignores SIGTERM: is its reservation given away before its container is gone?
  job stubborn $(res 4 128M) $(on b) --stop-grace-period 30s -- 'trap "echo got-term" TERM; while :; do sleep 1; done'
  await stubborn running
  job next $(res 4 128M) $(on b) -- 'sleep 5'
  local t0; t0=$(date +%s)
  show na service rm stubborn
  sleep 4
  local old new; old=$(running_on nb stubborn); new=$(running_on nb next)
  say "4 s after rm: old container '${old:-gone}', next job state $(state next)"
  if [ -n "$old" ] && [ -n "$new" ]; then check AC4 SEEN "RESERVATION RELEASED EARLY: the next job runs while the removed one is still in its grace period"
  elif [ -n "$old" ]; then check AC4 SEEN "the reservation is held while the removed container is still stopping"
  else check AC4 SEEN "the removed container was gone within 4 s despite a 30 s grace period"; fi
  gone() { [ -z "$(running_on nb stubborn)" ]; }
  wait_until 60 gone && check AC4 SEEN "removed container stopped about $(( $(date +%s) - t0 )) s after rm" || check AC4 FAIL "removed container still running after 60 s"
  describe next
}

swarm_back() { na node ls; }
workers_ready() { [ "$(na node ls --format '{{.Status}}' | grep -c Ready)" = 2 ]; }

e80_manager_restart() {
  job long $(res 1 128M) $(on b) -- 'echo begin; sleep 60; echo end'
  job short $(res 1 128M) $(on b) -- 'echo begin; sleep 15; echo end; exit 5'
  job waiting $(res 8 128M) -- true
  await long running; await short running
  local l s w; l=$(task long); s=$(task short); w=$(task waiting)
  show dk restart -t 5 "$NODE_A"; arm_ttl "$NODE_A"
  wait_until 90 swarm_back || { check AC4 FAIL "manager did not come back"; return 1; }
  wait_until 60 workers_ready || say "nodes not both Ready"
  await_done long 120; await_done short 60
  describe long; describe short; describe waiting
  [ "$(task long)" = "$l" ] && [ "$(task short)" = "$s" ] && [ "$(task waiting)" = "$w" ] \
    && check AC4 PASS "manager restart keeps services and task ids" || check AC4 FAIL "task ids changed across a manager restart"
  [ "$(state long)" = complete ] && [ "$(exit_code short)" = 5 ] && check AC4 PASS "outcomes of worker tasks are right after the restart" || check AC4 FAIL "long=$(state long) short=$(state short)/$(exit_code short)"
  [ "$(ran_on nb long | wc -l | tr -d ' ')" = 1 ] && [ "$(ran_on nb short | wc -l | tr -d ' ')" = 1 ] && check AC4 PASS "nothing ran twice" || check AC4 FAIL "duplicate containers after restart"
  show na service logs --raw short

  say "manager unreachable (paused) while a task finishes"
  job away $(res 1 128M) $(on b) -- 'echo begin; sleep 10; echo end'
  await away running; local a; a=$(task away)
  show dk pause "$NODE_A"; sleep 40
  say "worker view during the outage: $(ran_on nb away)"
  show dk unpause "$NODE_A"
  wait_until 60 workers_ready || say "nodes not both Ready"
  await_done away 60; describe away
  [ "$(task away)" = "$a" ] && [ "$(state away)" = complete ] && [ "$(ran_on nb away | wc -l | tr -d ' ')" = 1 ] \
    && check AC4 PASS "a task that finished during a manager outage is reported complete, once" || check AC4 FAIL "after outage: $(state away), $(tasks away | wc -l) tasks"
}

# run an unpinned job on B while leaving A free for a replacement: fill A, submit, empty A again
unpinned_on_b() { # name seconds
  job filler $(res 2 128M) $(on a) -- "sleep $LONG"; await filler running
  job "$1" $(res 1 128M) -- "sleep $2"; await "$1" running
  na service rm filler >/dev/null; sleep 12
  [ "$(node_of "$1")" = "$NODE_B" ]
}

e85_worker_loss() {
  unpinned_on_b lost 90 || { check AC4 SEEN "could not get 'lost' onto B ($(node_of lost))"; return 0; }
  show dk pause "$NODE_B"
  sleep 45
  show na node ls
  describe lost; show na service ps --no-trunc lost
  check AC4 SEEN "worker unreachable 45 s: $(tasks lost | wc -l | tr -d ' ') task(s), states: $(na service ps --format '{{.CurrentState}}' lost | tr '\n' ';')"
  show dk unpause "$NODE_B"
  wait_until 60 workers_ready || say "nodes not both Ready"
  sleep 15; show na service ps --no-trunc lost
  check AC4 SEEN "worker back: containers on A '$(ran_on na lost | tr '\n' ';')' on B '$(ran_on nb lost | tr '\n' ';')'"
  reset_jobs

  say "worker daemon restart under a running job"
  unpinned_on_b dies 60 || { check AC4 SEEN "could not get 'dies' onto B ($(node_of dies))"; return 0; }
  show dk restart -t 5 "$NODE_B"; arm_ttl "$NODE_B"
  wait_until 90 workers_ready || say "nodes not both Ready"
  sleep 20; describe dies; show na service ps --no-trunc dies
  check AC4 SEEN "worker restart: $(tasks dies | wc -l | tr -d ' ') task(s), states: $(na service ps --format '{{.CurrentState}}' dies | tr '\n' ';')"
}

e90_pending_causes_network_secrets() {
  na service create --detach --quiet --name no-image --label devq.managed=true --mode replicated-job --restart-condition none --no-resolve-image "$REG_ADDR/devq-lab/job@sha256:$(printf '%064d' 0)" true >/dev/null
  sleep 20; describe no-image
  check AC3 SEEN "missing image: $(state no-image) '$(field no-image '{{.Status.Err}}')'"
  show na service ps --no-trunc no-image

  printf 'lab-only-value' | na_stdin secret create bf-lab-secret - >/dev/null
  job net $(res 0.5 64M) $(on b) --secret bf-lab-secret -- "ip -4 addr show | grep inet; wget -T 5 -qO- http://$REG_ADDR/v2/ && echo ' reached-lab-address'; ls -l /run/secrets/; wc -c </run/secrets/bf-lab-secret; sleep 5"
  await_done net 60; describe net
  show na service logs --raw net
  check AC4 SEEN "job with no --network: $(na service logs --raw net 2>&1 | grep -c reached-lab-address) successful call(s) to an address outside the node (the coordinator's case)"
  na service rm net >/dev/null; sleep 3
  show na secret rm bf-lab-secret
}
na_stdin() { dk exec -i "$NODE_A" docker "$@"; }

# The same job through bollard (build-probe.sh first). The probe joins the manager's network namespace, so
# the nested API never has to listen anywhere but loopback.
e95_bollard() {
  dk volume inspect "$PROBE_VOLUME" >/dev/null 2>&1 || { check AC5 SEEN "bollard probe not built, skipped"; return 0; }
  if show_status dk run --rm --platform "$PLATFORM" --network "container:$NODE_A" --memory 256m --memory-swap 256m --cpus 0.5 \
      -v "$PROBE_VOLUME:/probe:ro" "${DEVQ_LAB_RUST_IMAGE:-rust:1.89-bookworm}" /probe/target/debug/bollard-probe "$JOB_IMAGE"
  then check AC5 PASS "bollard created, watched, read and removed a replicated job with reservations"
  else check AC5 FAIL "bollard probe failed"; fi
}
show_status() { say "\$ $*"; "$@" 2>&1; }
