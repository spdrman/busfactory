#!/usr/bin/env python3
import os
import random
import sys

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import timed_report

failures = []


def check(name, condition, detail=""):
    print(("ok   " if condition else "FAIL ") + name + ((" " + str(detail)) if detail and not condition else ""))
    if not condition:
        failures.append(name)


def make(arm, rep, scale):
    rng = random.Random(rep)
    lines = []
    for client in range(1, 21):
        clock = 0
        for job in range(1, 4):
            hold = 40 + 10 * (client % 3)
            wait_us = int(scale * (1000 + rng.randint(0, 200)) * (job + client))
            lines.append("TIME|%s|two_slots|%d|c%02d-%d|%d|%d|%d|1" % (arm, rep, client, job, hold, clock, clock + wait_us + hold * 1000))
            clock += wait_us + hold * 1000
    return lines


def text(reps, local_scale, remote_scale):
    lines = ["noise line"]
    for rep in range(reps):
        for arm, scale in [("native-wf", 1.0), ("local-rigyard", local_scale), ("rigyard-offrig", remote_scale)]:
            lines += make(arm, rep, scale)
    lines.append("TIME|native-wf|two_slots|0|f1-1|30|0|10|0")
    return "\n".join(lines) + "\n"


def verdict(result, row_id):
    return next(v for v in result["verdicts"] if v["id"] == row_id)["verdict"]


rows = timed_report.parse_times(text(10, 1.0, 0.5))
check("only workload jobs are read, the fault job is not", len(rows) == 1800 and all(r["token"].startswith("c") for r in rows), len(rows))
same = timed_report.evaluate(rows)
check("equal arms pass T01 to T03", [verdict(same, i) for i in ("T01", "T02", "T03")] == ["PASS"] * 3, same["verdicts"][:3])
check("ten paired runs pass T10", verdict(same, "T10") == "PASS", same["verdicts"][9])
check("T04 T05 T09 T12 stay UNPROVEN", all(verdict(same, i) == "UNPROVEN" for i in ("T04", "T05", "T09", "T12")))
check("the remote rows stay UNPROVEN with a fake far end", all(verdict(same, i) == "UNPROVEN" for i in ("T06", "T07", "T08")))
slow = timed_report.evaluate(timed_report.parse_times(text(10, 1.5, 1.0)))
check("a local arm that waits 1.5 times as long fails T02", verdict(slow, "T02") == "FAIL", slow["verdicts"][1])
few = timed_report.evaluate(timed_report.parse_times(text(4, 1.0, 1.0)))
check("four paired runs fail T10", verdict(few, "T10") == "FAIL", few["verdicts"][9])
none = timed_report.evaluate([])
check("no rows at all leaves T01 UNPROVEN", verdict(none, "T01") == "UNPROVEN")
point, low, high = timed_report.bootstrap([1.0, 1.0, 1.0, 1.0])
check("a ratio that never moves has a zero width interval", (point, low, high) == (1.0, 1.0, 1.0), (point, low, high))
point, low, high = timed_report.bootstrap([0.9, 1.1, 1.0, 1.2, 0.8, 1.0, 1.05, 0.95, 1.0, 1.0])
check("the interval holds the mean", low <= point <= high, (point, low, high))
a = timed_report.bootstrap([0.9, 1.1, 1.0, 1.2])
b = timed_report.bootstrap([0.9, 1.1, 1.0, 1.2])
check("the seed makes the interval repeat", a == b)
print("%d failed" % len(failures) if failures else "all checks ok")
sys.exit(1 if failures else 0)
