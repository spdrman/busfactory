#!/usr/bin/env python3
import argparse
import fcntl
import json
import os
import resource
import shutil
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import trace_common


def counter_admit(state_dir, events, job, project, mem_mb, reduce_after, lower_to):
    path = os.path.join(state_dir, "admit.json")
    while True:
        with open(os.path.join(state_dir, "admit.lock"), "a+") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            with open(path, encoding="utf-8") as fh:
                state = json.load(fh)
            if state["running"] < state["limit"]:
                state["running"] += 1
                with open(path, "w", encoding="utf-8") as fh:
                    json.dump(state, fh)
                trace_common.append_event(events, ev="ADMIT", job=job, project=project, mem_mb=mem_mb)
                return
        time.sleep(0.002)


def counter_release(state_dir, events, job, reduce_after, lower_to):
    path = os.path.join(state_dir, "admit.json")
    with open(os.path.join(state_dir, "admit.lock"), "a+") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        with open(path, encoding="utf-8") as fh:
            state = json.load(fh)
        state["running"] -= 1
        state["done"] += 1
        trace_common.append_event(events, ev="RELEASE", job=job)
        if reduce_after and state["limit"] != lower_to and state["done"] >= reduce_after:
            state["limit"] = lower_to
            trace_common.append_event(events, ev="LIMIT", limit=lower_to)
        with open(path, "w", encoding="utf-8") as fh:
            json.dump(state, fh)


def probe(args):
    out = []
    while not os.path.exists(args.stop):
        start = time.monotonic_ns()
        subprocess.run(["true"], check=False)
        out.append(time.monotonic_ns() - start)
        time.sleep(0.05)
    with open(args.out, "w", encoding="utf-8") as fh:
        json.dump(out, fh)


def burn(args):
    trace_common.append_event(args.events, ev="START", job=args.job)
    if args.cargo_dir:
        env = dict(os.environ, CARGO_TARGET_DIR=os.path.join(args.cargo_dir, "target"))
        subprocess.run(["cargo", "test", "--offline", "--quiet", "--workspace"], cwd=os.path.join(args.cargo_dir, "tree"), env=env, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        trace_common.append_event(args.events, ev="END", job=args.job, maxrss_kb=resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss)
        return
    block = bytearray(args.mem_mb * 1024 * 1024) if args.mem_mb else b""
    for i in range(0, len(block), 4096):
        block[i] = 1
    peak_kb = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    time.sleep(args.ticks * args.tick_ms / 1000.0)
    trace_common.append_event(args.events, ev="END", job=args.job, maxrss_kb=peak_kb)


def client(args):
    with open(args.workload, encoding="utf-8") as fh:
        workload = json.load(fh)
    spec = next(c for c in workload["clients"] if c["client"] == args.client)
    reduce_spec = workload["phases"].get(args.phase, {})
    for job in spec["jobs"]:
        trace_common.append_event(args.events, ev="SUBMIT", job=job["job"], client=args.client, project=spec["project"])
        burner = [sys.executable, "-I", os.path.join(HERE, "replay.py"), "burn", "--events", args.events, "--job", job["job"],
                  "--ticks", str(job["ticks"]), "--tick-ms", str(args.tick_ms), "--mem-mb", str(args.mem_mb)]
        if args.fixtures:
            work = os.path.join(args.state_dir, "work", args.client)
            if not os.path.exists(work):
                os.makedirs(work)
                shutil.copytree(os.path.join(args.fixtures, "small" if spec["project"] == "A" else "large"), os.path.join(work, "tree"))
            burner += ["--cargo-dir", work]
        if args.launcher == "counter":
            counter_admit(args.state_dir, args.events, job["job"], spec["project"], job["mem_mb"], 0, 0)
            try:
                subprocess.run(burner, check=True)
            finally:
                counter_release(args.state_dir, args.events, job["job"], reduce_spec.get("after_jobs_done", 0), reduce_spec.get("lower_to", 0))
        elif args.launcher == "none":
            subprocess.run(burner, check=True)
        else:
            subprocess.run(args.launcher.split() + burner, check=True)


def read_oom():
    path = "/sys/fs/cgroup/memory.events"
    if not os.path.exists(path):
        return None
    with open(path, encoding="utf-8") as fh:
        return dict(line.split() for line in fh if line.strip())


def run(args):
    with open(args.workload, encoding="utf-8") as fh:
        workload = json.load(fh)
    phase = workload["phases"][args.phase]
    out_dir = args.out or tempfile.mkdtemp(prefix="ry01-trace-")
    os.makedirs(out_dir, exist_ok=True)
    events = os.path.join(out_dir, "events.jsonl")
    open(events, "w").close()
    state_dir = os.path.join(out_dir, "state")
    os.makedirs(state_dir, exist_ok=True)
    with open(os.path.join(state_dir, "admit.json"), "w", encoding="utf-8") as fh:
        json.dump({"running": 0, "limit": phase["limit"], "done": 0}, fh)
    trace_common.append_event(events, ev="LIMIT", limit=phase["limit"])
    names = [c["client"] for c in workload["clients"]][: args.clients]
    oom_before = read_oom()
    probe_proc = None
    stop_file = os.path.join(out_dir, "stop-probe")
    if args.timed:
        os.environ["RY01_TIMED"] = "1"
        probe_proc = subprocess.Popen([sys.executable, "-I", os.path.join(HERE, "replay.py"), "probe", "--stop", stop_file, "--out", os.path.join(out_dir, "latency.json")])
    procs = []
    for name in names:
        cmd = [sys.executable, "-I", os.path.join(HERE, "replay.py"), "client", "--workload", args.workload, "--client", name,
               "--phase", args.phase, "--events", events, "--state-dir", state_dir, "--launcher", args.launcher,
               "--tick-ms", str(args.tick_ms), "--mem-mb", str(args.mem_mb)]
        if args.fixtures:
            cmd += ["--fixtures", args.fixtures]
        procs.append(subprocess.Popen(cmd))
    codes = [p.wait() for p in procs]
    oom_after = read_oom()
    latencies = []
    if probe_proc:
        open(stop_file, "w").close()
        probe_proc.wait()
        with open(os.path.join(out_dir, "latency.json"), encoding="utf-8") as fh:
            latencies = json.load(fh)
    expected = sum(len(c["jobs"]) for c in workload["clients"] if c["client"] in names)
    report = trace_common.analyze(trace_common.read_events(events), expected)
    report["client_exit_codes_nonzero"] = sum(1 for c in codes if c)
    report["oom_events_before"] = oom_before
    report["oom_events_after"] = oom_after
    if args.timed:
        report["timed"] = trace_common.timed_summary(trace_common.read_events(events), latencies)
    report["launcher"] = args.launcher
    report["phase"] = args.phase
    report["events_file"] = events
    json.dump(report, sys.stdout, indent=1, sort_keys=True)
    sys.stdout.write("\n")
    sys.exit(1 if report["client_exit_codes_nonzero"] else 0)


def main():
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run")
    r.add_argument("--workload", required=True)
    r.add_argument("--phase", required=True, choices=["two_slots", "one_slot", "reduce"])
    r.add_argument("--launcher", default="counter")
    r.add_argument("--clients", type=int, default=20)
    r.add_argument("--tick-ms", type=int, default=15)
    r.add_argument("--mem-mb", type=int, default=8)
    r.add_argument("--out")
    r.add_argument("--timed", action="store_true")
    r.add_argument("--fixtures")
    c = sub.add_parser("client")
    c.add_argument("--workload", required=True)
    c.add_argument("--client", required=True)
    c.add_argument("--phase", required=True)
    c.add_argument("--events", required=True)
    c.add_argument("--state-dir", required=True)
    c.add_argument("--launcher", required=True)
    c.add_argument("--tick-ms", type=int, required=True)
    c.add_argument("--mem-mb", type=int, required=True)
    c.add_argument("--fixtures")
    b = sub.add_parser("burn")
    b.add_argument("--events", required=True)
    b.add_argument("--job", required=True)
    b.add_argument("--ticks", type=int, required=True)
    b.add_argument("--tick-ms", type=int, required=True)
    b.add_argument("--mem-mb", type=int, required=True)
    b.add_argument("--cargo-dir")
    p = sub.add_parser("probe")
    p.add_argument("--stop", required=True)
    p.add_argument("--out", required=True)
    args = parser.parse_args()
    {"run": run, "client": client, "burn": burn, "probe": probe}[args.cmd](args)


if __name__ == "__main__":
    main()
