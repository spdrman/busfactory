#!/usr/bin/env python3
import json
import os
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import make_workload
import sim

PHASE_LIMIT = {"two_slots": 2, "one_slot": 1, "reduce": 2}
failures = []


def check(name, ok, detail=""):
    print(("PASS " if ok else "FAIL ") + name + ((" " + str(detail)) if detail and not ok else ""))
    if not ok:
        failures.append(name)


def run_replay(workload, phase, launcher, clients, out):
    cmd = [sys.executable, "-I", os.path.join(HERE, "replay.py"), "run", "--workload", workload, "--phase", phase,
           "--launcher", launcher, "--clients", str(clients), "--out", out]
    done = subprocess.run(cmd, capture_output=True, text=True)
    return json.loads(done.stdout), done.returncode


def main():
    launcher = "counter"
    keep = False
    for a in sys.argv[1:]:
        if a.startswith("--launcher="):
            launcher = a.split("=", 1)[1]
    workload_path = os.path.join(HERE, "workload.json")
    with open(workload_path, encoding="utf-8") as fh:
        text = fh.read()
    check("workload.json equals what make_workload.py generates", text == json.dumps(make_workload.build(), indent=1, sort_keys=True) + "\n")
    workload = json.loads(text)
    check("20 clients, 3 jobs each, two projects", len(workload["clients"]) == 20 and all(len(c["jobs"]) == 3 for c in workload["clients"]) and {c["project"] for c in workload["clients"]} == {"A", "B"})
    with tempfile.TemporaryDirectory() as tmp:
        digests = subprocess.run([sys.executable, "-I", os.path.join(HERE, "gen_fixtures.py"), tmp], capture_output=True, text=True)
        check("fixture trees match the pinned digests", json.loads(digests.stdout) == workload["fixture_digests"], digests.stdout)
        for phase, limit in PHASE_LIMIT.items():
            for policy in ("fifo", "project-fair"):
                first, _ = sim.summarize(workload, phase, policy)
                second, _ = sim.summarize(workload, phase, policy)
                tag = "sim " + phase + " " + policy
                check(tag + ": two runs give identical event logs (tolerance zero)", first == second)
                check(tag + ": all 60 jobs done, none admitted over the limit", first["jobs_done"] == 60 and first["excess_admissions"] == 0 and first["max_admitted_concurrency"] <= limit, first["excess_detail"])
                check(tag + ": no admission after the limit change while at the new limit", first["excess_after_limit_change"] == 0)
                if phase == "reduce":
                    check(tag + ": limit lowered once to one", first["final_limit"] == 1 and first["limit_changes"] == 2)
                check(tag + ": each project finishes all 30 jobs", first["jobs_by_project"] == {"A": 30, "B": 30})
        for phase, limit in PHASE_LIMIT.items():
            reports = []
            for rep in (1, 2):
                report, code = run_replay(workload_path, phase, launcher, 20, os.path.join(tmp, "%s-%s-%d" % (launcher, phase, rep)))
                reports.append(report)
                tag = "replay %s %s run %d" % (launcher, phase, rep)
                check(tag + ": clients exited 0 and 60 jobs done", code == 0 and report["jobs_done"] == 60, (code, report["jobs_done"]))
                check(tag + ": nothing admitted over the limit", report["excess_admissions"] == 0 and report["max_admitted_concurrency"] <= limit, {k: report[k] for k in ("excess_admissions", "max_admitted_concurrency", "max_process_concurrency")})
                check(tag + ": no admission after the limit change while at the new limit", report["excess_after_limit_change"] == 0)
                if phase == "reduce":
                    check(tag + ": limit lowered to one", report["final_limit"] == 1)
            keys = ("jobs_done", "jobs_by_project", "final_limit", "excess_admissions", "limit_changes")
            check("replay %s %s: the two runs agree on %s" % (launcher, phase, "/".join(keys)), all(reports[0][k] == reports[1][k] for k in keys))
        unprotected, _ = run_replay(workload_path, "two_slots", "none", 20, os.path.join(tmp, "none"))
        check("negative control: with no admission the observer sees more than two at once", unprotected["max_process_concurrency"] > 2 and unprotected["excess_admissions"] > 0, unprotected["max_process_concurrency"])
        prefixed, code = run_replay(workload_path, "two_slots", "env", 4, os.path.join(tmp, "prefix"))
        check("prefix launcher mode runs a command through an external wrapper", code == 0 and prefixed["jobs_done"] == 12, prefixed["jobs_done"])
    print("RESULT", "FAIL" if failures else "OK", len(failures))
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
