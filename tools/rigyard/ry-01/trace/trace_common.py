import fcntl
import json
import os


def append_event(path, **fields):
    with open(path, "a+", encoding="utf-8") as fh:
        fcntl.flock(fh, fcntl.LOCK_EX)
        fh.seek(0)
        seq = sum(1 for _ in fh) + 1
        record = {"seq": seq}
        record.update(fields)
        fh.write(json.dumps(record, sort_keys=True) + "\n")
        fh.flush()
        os.fsync(fh.fileno())
        fcntl.flock(fh, fcntl.LOCK_UN)
    return seq


def read_events(path):
    with open(path, encoding="utf-8") as fh:
        return [json.loads(line) for line in fh if line.strip()]


def analyze(events, jobs_expected=None):
    admit_kind = "ADMIT" if any(e["ev"] == "ADMIT" for e in events) else "START"
    release_kind = "RELEASE" if admit_kind == "ADMIT" else "END"
    limit = None
    running = 0
    admitted_running = 0
    max_admitted = 0
    max_processes = 0
    processes = 0
    excess = []
    after_change = []
    changes = []
    submit_seq = {}
    waits = {}
    project_of = {}
    peak_declared_mem = 0
    declared_mem = {}
    done = 0
    for e in events:
        kind = e["ev"]
        if kind == "LIMIT":
            limit = e["limit"]
            changes.append(e["seq"])
        elif kind == "SUBMIT":
            submit_seq[e["job"]] = e["seq"]
            project_of[e["job"]] = e["project"]
        elif kind == admit_kind:
            if limit is not None and admitted_running >= limit:
                excess.append({"seq": e["seq"], "job": e["job"], "running": admitted_running, "limit": limit})
                if changes:
                    after_change.append(e["seq"])
            admitted_running += 1
            max_admitted = max(max_admitted, admitted_running)
            declared_mem[e["job"]] = e.get("mem_mb", 0)
            peak_declared_mem = max(peak_declared_mem, sum(declared_mem.values()))
            waits[e["job"]] = e["seq"] - submit_seq.get(e["job"], e["seq"])
        elif kind == release_kind:
            admitted_running -= 1
            declared_mem.pop(e["job"], None)
            done += 1
        if kind == "START":
            processes += 1
            max_processes = max(max_processes, processes)
        elif kind == "END":
            processes -= 1
    by_project = {}
    for job, wait in waits.items():
        by_project.setdefault(project_of.get(job, "?"), []).append(wait)
    return {
        "admission_events": admit_kind,
        "jobs_admitted": len(waits),
        "jobs_done": done,
        "jobs_expected": jobs_expected,
        "max_admitted_concurrency": max_admitted,
        "max_process_concurrency": max_processes,
        "peak_declared_mem_mb": peak_declared_mem,
        "excess_admissions": len(excess),
        "excess_after_limit_change": len(after_change),
        "limit_changes": len(changes),
        "final_limit": limit,
        "queue_wait_events_max": max(waits.values()) if waits else 0,
        "queue_wait_events_by_project_max": {p: max(v) for p, v in sorted(by_project.items())},
        "jobs_by_project": {p: len(v) for p, v in sorted(by_project.items())},
        "excess_detail": excess[:5],
    }
