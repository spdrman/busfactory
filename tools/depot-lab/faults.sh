# Fault injection for the depot lab (#419), sourced after lib.sh. Everything acts on this lab's own
# containers and network, from outside the nodes. Nodes run with --rm, so a node is paused, cut off or
# restarted, never stopped.

worker_pause()     { dk pause "$NODE_B"; }           # the worker freezes: loss without a goodbye
worker_unpause()   { dk unpause "$NODE_B"; }
worker_partition() { dk network disconnect "$NET" "$NODE_B"; }   # alive and still running jobs, unheard
worker_heal()      { dk network connect --ip "$IP_B" "$NET" "$NODE_B"; }

node_state() { na node inspect --format '{{.Status.State}}' "$1" | tr -d '\r'; }
node_is()    { [ "$(node_state "$1")" = "$2" ]; }

# A service depot did not make: no depot labels and no tasks, so it never counts as a job still running.
# Whatever runs against the pool, it has to survive.
plant_foreign() {
  na service create --detach --quiet --name bf-foreign --replicas 0 "$JOB_IMAGE" true >/dev/null
}
foreign_intact() { [ "$(na service inspect --format '{{.Spec.Name}}' bf-foreign 2>/dev/null | tr -d '\r')" = bf-foreign ]; }

# reserved_on <na|nb>: "<NanoCPUs> <bytes> <containers> <containers without a limit>" over the job
# containers a node is running right now, read from the node itself (guards and the foreign service aside).
reserved_on() {
  local ids
  ids=$("$1" ps -q --filter label=depot.job-lab=1) || return 1
  [ -n "$ids" ] || { echo "0 0 0 0"; return 0; }
  "$1" inspect --format '{{.HostConfig.NanoCpus}} {{.HostConfig.Memory}}' $ids |
    awk '{ c += $1; m += $2; n++; if ($1 == 0 || $2 == 0) u++ } END { printf "%.0f %.0f %d %d\n", c, m, n, u }'
}
