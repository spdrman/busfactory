import fcntl
import json
import os
import time


def append_event(path, **fields):
    with open(path, "a+", encoding="utf-8") as fh:
        fcntl.flock(fh, fcntl.LOCK_EX)
        fh.seek(0)
        seq = sum(1 for _ in fh) + 1
        record = {"seq": seq}
        if os.environ.get("RY01_TIMED") == "1":
            record["t_ns"] = time.monotonic_ns()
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


def percentile(values, pct):
    ordered = sorted(values)
    if not ordered:
        return None
    return ordered[max(0, -(-len(ordered) * pct // 100) - 1)]


def timed_summary(events, latencies_ns):
    submit = {}
    admit_kind = "ADMIT" if any(e["ev"] == "ADMIT" for e in events) else "START"
    waits_ms = {}
    last_end = {}
    client_of = {}
    first_t = min(e["t_ns"] for e in events)
    peak_rss = 0
    for e in events:
        if e["ev"] == "SUBMIT":
            submit[e["job"]] = e["t_ns"]
            client_of[e["job"]] = e["client"]
        elif e["ev"] == admit_kind:
            waits_ms.setdefault(e.get("project", "?"), []).append((e["t_ns"] - submit[e["job"]]) / 1e6)
        elif e["ev"] == "END":
            last_end[client_of.get(e["job"], "?")] = e["t_ns"]
            peak_rss = max(peak_rss, e.get("maxrss_kb", 0))
    return {
        "queue_wait_ms_p50_p95_by_project": {p: [percentile(v, 50), percentile(v, 95)] for p, v in sorted(waits_ms.items())},
        "edit_to_valid_result_ms_p50_p95": [percentile([(t - first_t) / 1e6 for t in last_end.values()], 50), percentile([(t - first_t) / 1e6 for t in last_end.values()], 95)],
        "peak_job_rss_kb_max": peak_rss,
        "interactive_probe_ms_p50_p95_max": [percentile([x / 1e6 for x in latencies_ns], 50), percentile([x / 1e6 for x in latencies_ns], 95), max(latencies_ns) / 1e6 if latencies_ns else None],
    }
