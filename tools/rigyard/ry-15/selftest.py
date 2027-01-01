#!/usr/bin/env python3
import os
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", "..", ".."))
sys.path.insert(0, HERE)
import report

PROTOCOL = os.path.join(ROOT, "docs", "rigyard", "ry-15", "protocol.csv")
GOLDEN = os.path.join(ROOT, "docs", "rigyard", "ry-01", "trace-ledger.json")
SHA = report.sha256_file(PROTOCOL)
CANDIDATES = {"local-rigyard": ["two_slots"], "rigyard-offrig": ["two_slots", "one_slot", "reduce"]}
REFERENCES = {"native-wf": ["two_slots"], "offrig-standalone": ["two_slots"]}
GOOD = {
    "submissions": 60, "admitted": 60, "refused": 0, "finished": 60, "failed": 0, "unknown": 0,
    "valid_checks": 60, "workload_jobs": 60, "limit_max": 2, "peak_alive": 2, "peak_sampled": 2,
    "overload_starts": 0, "duplicate_executions": 0, "leaks": 0, "false_passes": 0, "unsafe_fallbacks": 0,
    "rest_active": 0, "rest_cpu": 0, "rest_mem": 0, "rest_queued": 0, "rest_quarantined": 0, "rest_held": 0, "rest_problems": 0,
}
GATE_CASES = [("fresh", "holds", "holds"), ("input_changed_after_exit_zero", "rejected", "rejected"),
              ("policy_changed", "rejected", "rejected"), ("step_missing", "rejected", "rejected")]


def lines(arms, reps=5, change=None, rung="3", control=1, sha=SHA, gate_unchecked=0, gate=True, gate_cases=None, overload_control=1):
    out = ["PILOT|protocol|-|0|sha256|" + sha, "PILOT|control|gate|0|always_holds_caught|" + str(control),
           "PILOT|control|overload|0|overload_seen|" + str(overload_control)]
    for arm, phases in arms.items():
        out.append("PILOT|%s|meta|0|rung|%s" % (arm, rung))
        for phase in phases:
            for rep in range(reps):
                values = dict(GOOD)
                if phase == "one_slot":
                    values.update(limit_max=1, peak_alive=1, peak_sampled=1)
                if arm == "rigyard-offrig" and phase == "two_slots":
                    values.update(submissions=63, refused=3, admitted=60)
                if change:
                    change(arm, phase, rep, values)
                for key, value in values.items():
                    out.append("PILOT|%s|%s|%d|%s|%s" % (arm, phase, rep, key, value))
    if gate:
        for rep in range(reps):
            for name, expected, got in GATE_CASES if gate_cases is None else gate_cases:
                out.append("PILOT|gate|cases|%d|case:%s|%s:%s" % (rep, name, expected, got))
            out.append("PILOT|gate|cases|%d|unchecked|%d" % (rep, gate_unchecked))
    return "\n".join(out) + "\n"


def judge(text, sha=SHA):
    rows = report.parse_rows(text)
    return report.evaluate(rows, report.load_protocol(PROTOCOL), sha, report.golden_rows(GOLDEN))


def everything():
    return {**CANDIDATES, **REFERENCES}


failures = []


def check(name, condition, detail=""):
    print(("ok   " if condition else "FAIL ") + name + ((" " + str(detail)) if detail and not condition else ""))
    if not condition:
        failures.append(name)


def blocked_by(result, metric, arm=None):
    return result["blocked"] and any(c["metric"] == metric and (arm is None or c["arm"] == arm) for c in result["causes"])


clean = judge(lines(everything()))
check("clean run is not blocked", not clean["blocked"], clean["causes"])
check("clean run at rung 3 leaves the functional line of F UNPROVEN", clean["f_line"].startswith("UNPROVEN"), clean["f_line"])
check("clean run names the local half as PASS", "local half PASS" in clean["f_line"], clean["f_line"])
real = judge(lines(everything(), rung="2"))
check("the same counts against a real worker read PASS", real["f_line"].startswith("PASS"), real["f_line"])
loud = judge(lines(everything(), change=lambda arm, phase, rep, values: values.update(overload_starts=58, leaks=63) if arm == "offrig-standalone" else None))
shown = report.render(loud, SHA, ["run-rust-01a2c39d.log"], [])
check("non zero counts of a reference arm do not block", not loud["blocked"], loud["causes"])
check("the report names the reference arms as never gating, with their counts",
      "never gate" in shown and "offrig-standalone: leaks 315, overload_starts 290" in shown, shown[:600])
check("the report says which runs every PASS rests on", "rests on run-rust-01a2c39d.log" in shown, shown[:600])

for metric, change in [
    ("duplicate_executions", lambda arm, phase, rep, v: v.update(duplicate_executions=1) if (arm, phase, rep) == ("rigyard-offrig", "two_slots", 3) else None),
    ("leaks", lambda arm, phase, rep, v: v.update(leaks=2) if arm == "local-rigyard" and rep == 0 else None),
    ("false_passes", lambda arm, phase, rep, v: v.update(false_passes=1) if arm == "rigyard-offrig" and phase == "reduce" else None),
    ("unsafe_fallbacks", lambda arm, phase, rep, v: v.update(unsafe_fallbacks=1) if arm == "rigyard-offrig" and phase == "two_slots" else None),
    ("overload_starts", lambda arm, phase, rep, v: v.update(overload_starts=1) if arm == "local-rigyard" else None),
    ("peak_alive_over_limit", lambda arm, phase, rep, v: v.update(peak_alive=3) if arm == "local-rigyard" and rep == 4 else None),
    ("unknown", lambda arm, phase, rep, v: v.update(unknown=1, finished=59) if arm == "rigyard-offrig" and phase == "one_slot" else None),
    ("failed", lambda arm, phase, rep, v: v.update(failed=1, finished=59) if arm == "local-rigyard" else None),
    ("valid_checks_minus_workload_jobs", lambda arm, phase, rep, v: v.update(valid_checks=58) if arm == "local-rigyard" else None),
    ("rest_not_zero", lambda arm, phase, rep, v: v.update(rest_quarantined=1) if arm == "rigyard-offrig" and phase == "reduce" else None),
    ("accounting_gap", lambda arm, phase, rep, v: v.update(finished=59) if arm == "local-rigyard" and rep == 2 else None),
]:
    result = judge(lines(everything(), change=change))
    check("a candidate with " + metric + " blocks rollout", blocked_by(result, metric), result["causes"])
    check("a candidate with " + metric + " makes the functional line FAIL", result["f_line"].startswith("FAIL"), result["f_line"])

for arm, phases in REFERENCES.items():
    result = judge(lines(everything(), change=lambda a, p, r, v, arm=arm: v.update(peak_alive=20, overload_starts=40, duplicate_executions=1, leaks=1) if a == arm else None))
    check("a reference arm with every failure blocks nothing: " + arm, not result["blocked"], result["causes"])
    check("the reference arm still shows its count: " + arm, any(r["arm"] == arm and r["metric"] == "peak_alive" and r["value"] == 20 for r in result["table"]))

for dropped in CANDIDATES:
    arms = {k: v for k, v in everything().items() if k != dropped}
    result = judge(lines(arms))
    check("a candidate that was not run blocks rollout: " + dropped, blocked_by(result, "arm_not_run", dropped), result["causes"])
    check("a candidate that was not run is not a PASS: " + dropped, not result["f_line"].startswith("PASS"), result["f_line"])

gap = {**CANDIDATES, **REFERENCES}
gap["rigyard-offrig"] = ["two_slots", "one_slot"]
result = judge(lines(gap))
check("a missing phase of a candidate blocks rollout", blocked_by(result, "phase_not_run", "rigyard-offrig"), result["causes"])

result = judge(lines(everything(), reps=4))
check("fewer than 5 repetitions blocks rollout", blocked_by(result, "repetitions_run"), result["causes"])

result = judge(lines(everything(), gate=False))
check("no gate samples at all blocks rollout", blocked_by(result, "gate_not_run"), result["causes"])

result = judge(lines(everything(), gate_cases=GATE_CASES + [("stale_but_accepted", "rejected", "holds")]))
check("a stale gate result that the recheck accepted is a false pass and blocks rollout", blocked_by(result, "false_passes", "local-rigyard") and blocked_by(result, "false_passes", "rigyard-offrig"), result["causes"])

result = judge(lines(everything(), gate_unchecked=1))
check("a gate result that skipped the recheck blocks rollout", blocked_by(result, "gate_samples_not_checked"), result["causes"])

result = judge(lines(everything(), control=0))
check("a recheck that cannot be told from always-holds blocks rollout", blocked_by(result, "negative_control"), result["causes"])

result = judge(lines(everything(), overload_control=0))
check("a count that cannot see an overload blocks rollout", blocked_by(result, "negative_control"), result["causes"])

result = judge(lines(everything(), sha="0" * 64))
check("a log run against another protocol blocks rollout", blocked_by(result, "protocol_sha256"), result["causes"])

timed = judge(lines(everything()))
check("every timed row reads UNPROVEN", all(v["verdict"] == "UNPROVEN" for v in timed["verdicts"] if v["line"] == "timed"), [v for v in timed["verdicts"] if v["line"] == "timed"][:2])

legacy = report.golden_rows(GOLDEN)
two = {(r["phase"], r["metric"]): r["value"] for r in legacy if r["arm"] == "legacy-depot" and r["rep"] == 0}
check("the legacy arm reads the golden ledger: 60 submissions in two_slots", two.get(("two_slots", "submissions")) == 60, two)
check("the legacy arm shows its one start over the lowered limit", two.get(("reduce", "overload_starts")) == 1, two)
check("the legacy arm shows 695 refusals in the capped run", any(r["arm"] == "legacy-depot" and r["phase"] == "capped" and r["metric"] == "refused" and r["value"] == 695 for r in legacy))


def git(folder, *args):
    subprocess.run(["git", "-C", folder, "-c", "user.name=t", "-c", "user.email=t@example.com", *args], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


with tempfile.TemporaryDirectory() as folder:
    git(folder, "init", "-q")
    protocol_file = os.path.join(folder, "protocol.csv")
    log_file = os.path.join(folder, "run.log")
    with open(protocol_file, "w") as fh:
        fh.write("x\n")
    git(folder, "add", "protocol.csv")
    git(folder, "commit", "-q", "-m", "protocol")
    with open(log_file, "w") as fh:
        fh.write("y\n")
    git(folder, "add", "run.log")
    git(folder, "commit", "-q", "-m", "run")
    check("a protocol committed before the log is accepted", report.protocol_came_first(folder, protocol_file, [log_file]) == [])
    with open(os.path.join(folder, "late.log"), "w") as fh:
        fh.write("z\n")
    check("a log that is not committed is reported", report.protocol_came_first(folder, protocol_file, [os.path.join(folder, "late.log")]) != [])
    git(folder, "add", "late.log")
    git(folder, "commit", "-q", "-m", "late")
    git(folder, "mv", "protocol.csv", "moved.csv")
    git(folder, "commit", "-q", "-m", "move")
    check("a protocol that does not exist as such in the history is reported", report.protocol_came_first(folder, os.path.join(folder, "moved.csv"), [log_file]) != [])
    git(folder, "checkout", "-q", "--orphan", "other")
    git(folder, "rm", "-rq", "--cached", ".")
    with open(os.path.join(folder, "p2.csv"), "w") as fh:
        fh.write("p\n")
    with open(os.path.join(folder, "early.log"), "w") as fh:
        fh.write("l\n")
    git(folder, "add", "early.log")
    git(folder, "commit", "-q", "-m", "log first")
    git(folder, "add", "p2.csv")
    git(folder, "commit", "-q", "-m", "protocol second")
    check("a protocol committed after the log is reported", report.protocol_came_first(folder, os.path.join(folder, "p2.csv"), [os.path.join(folder, "early.log")]) != [])

print("%d failed" % len(failures) if failures else "all checks ok")
sys.exit(1 if failures else 0)
