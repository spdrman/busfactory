#!/usr/bin/env python3
import collections
import hashlib
import json
import os
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import trace_common


def simulate(workload, phase, policy):
    spec = workload["phases"][phase]
    limit = spec["limit"]
    lower_to = spec.get("lower_to")
    after = spec.get("after_jobs_done")
    clients = {c["client"]: c for c in workload["clients"]}
    next_job = {name: 0 for name in clients}
    queue = []
    events = []
    ticks_at = {}
    seq = 0

    def emit(**fields):
        nonlocal seq
        seq += 1
        record = {"seq": seq}
        record.update(fields)
        events.append(record)

    def submit(name, tick):
        job = clients[name]["jobs"][next_job[name]]
        emit(ev="SUBMIT", job=job["job"], client=name, project=clients[name]["project"], tick=tick)
        queue.append({"client": name, "job": job, "project": clients[name]["project"], "arrived": seq})
        next_job[name] += 1

    emit(ev="LIMIT", limit=limit, tick=0)
    for name in sorted(clients):
        submit(name, 0)
    running = []
    done = 0
    last_project = None
    tick = 0
    started_by_project = collections.Counter()
    while queue or running:
        for item in sorted([r for r in running if r["ends"] == tick], key=lambda r: r["job"]["job"]):
            running.remove(item)
            done += 1
            emit(ev="RELEASE", job=item["job"]["job"], client=item["client"], tick=tick)
            if lower_to is not None and limit != lower_to and done >= after:
                limit = lower_to
                emit(ev="LIMIT", limit=limit, tick=tick)
            if next_job[item["client"]] < len(clients[item["client"]]["jobs"]):
                submit(item["client"], tick)
        while queue and len(running) < limit:
            if policy == "fifo":
                pick = min(queue, key=lambda q: q["arrived"])
            else:
                projects = sorted({q["project"] for q in queue})
                if last_project in projects and len(projects) > 1:
                    projects = [p for p in projects if p != last_project]
                elif len(projects) > 1:
                    projects = [min(projects, key=lambda p: started_by_project[p])]
                pick = min((q for q in queue if q["project"] == projects[0]), key=lambda q: q["arrived"])
            queue.remove(pick)
            last_project = pick["project"]
            started_by_project[pick["project"]] += 1
            emit(ev="ADMIT", job=pick["job"]["job"], client=pick["client"], project=pick["project"], mem_mb=pick["job"]["mem_mb"], tick=tick)
            running.append({"client": pick["client"], "job": pick["job"], "ends": tick + pick["job"]["ticks"]})
            ticks_at[pick["job"]["job"]] = tick
        if running or queue:
            future = [r["ends"] for r in running]
            tick = min(future) if future else tick + 1
    return events, tick


def summarize(workload, phase, policy):
    events, makespan = simulate(workload, phase, policy)
    expected = sum(len(c["jobs"]) for c in workload["clients"])
    report = trace_common.analyze(events, expected)
    submitted = {}
    wait_ticks = collections.defaultdict(list)
    finished = {}
    for e in events:
        if e["ev"] == "SUBMIT":
            submitted[e["job"]] = e["tick"]
        elif e["ev"] == "ADMIT":
            wait_ticks[e["project"]].append(e["tick"] - submitted[e["job"]])
        elif e["ev"] == "RELEASE":
            finished[e["client"]] = e["tick"]
    report["makespan_ticks"] = makespan
    report["queue_wait_ticks_max_by_project"] = {p: max(v) for p, v in sorted(wait_ticks.items())}
    report["queue_wait_ticks_mean_by_project"] = {p: round(sum(v) / len(v), 2) for p, v in sorted(wait_ticks.items())}
    report["edit_to_valid_result_ticks_max"] = max(finished.values())
    report["edit_to_valid_result_ticks_min"] = min(finished.values())
    report["digest"] = hashlib.sha256(json.dumps(events, sort_keys=True).encode()).hexdigest()
    return report, events


def main():
    path = sys.argv[1]
    with open(path, encoding="utf-8") as fh:
        workload = json.load(fh)
    out = []
    for phase in ("two_slots", "one_slot", "reduce"):
        for policy in ("fifo", "project-fair"):
            first, events = summarize(workload, phase, policy)
            second, _ = summarize(workload, phase, policy)
            first["identical_on_second_run"] = first == second
            first["phase"] = phase
            first["policy"] = policy
            out.append(first)
    json.dump(out, sys.stdout, indent=1, sort_keys=True)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
