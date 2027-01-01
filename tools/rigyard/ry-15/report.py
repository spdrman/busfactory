#!/usr/bin/env python3
import argparse
import csv
import hashlib
import json
import os
import re
import subprocess
import sys

sys.dont_write_bytecode = True

ROW = re.compile(r"PILOT\|([^|\r\n]*)\|([^|\r\n]*)\|(\d+)\|([^|\r\n]*)\|(.*?)\s*$")
CANDIDATES = {"local-rigyard": ["two_slots"], "rigyard-offrig": ["two_slots", "one_slot", "reduce"]}
REFERENCES = ["native-wf", "offrig-standalone", "legacy-depot"]
SUMMED = {"submissions", "admitted", "refused", "finished", "failed", "unknown", "valid_checks", "workload_jobs", "overload_starts",
          "duplicate_executions", "leaks", "false_passes", "unsafe_fallbacks"}
OPS = {"==": lambda a, b: a == b, ">=": lambda a, b: a >= b, "<=": lambda a, b: a <= b}
REST = ["rest_active", "rest_cpu", "rest_mem", "rest_queued", "rest_quarantined", "rest_held", "rest_problems"]


def sha256_file(path):
    with open(path, "rb") as fh:
        return hashlib.sha256(fh.read()).hexdigest()


def parse_rows(text):
    rows = []
    for line in text.splitlines():
        found = ROW.search(line)
        if found:
            arm, phase, rep, metric, value = found.groups()
            rows.append({"arm": arm, "phase": phase, "rep": int(rep), "metric": metric, "value": int(value) if metric != "sha256" and re.fullmatch(r"-?\d+", value) else value})
    return rows


def load_protocol(path):
    with open(path, encoding="utf-8", newline="") as fh:
        return list(csv.DictReader(fh))


def golden_rows(path):
    with open(path, encoding="utf-8") as fh:
        golden = json.load(fh)
    rows = []
    for run in golden:
        phase = "capped" if run["accepted_cap"] else run["phase"]
        per = run["per_client"].values()
        admitted = sum(c["admitted"] for c in per)
        refused = sum(c["refused"] for c in per)
        buses = run["at_rest"]["fleet"]["buses"]
        values = {
            "submissions": run["creates"] + refused, "admitted": admitted, "refused": refused, "finished": run["jobs_finished"],
            "failed": 0, "unknown": 0, "valid_checks": run["jobs_finished"], "workload_jobs": run["jobs_total"],
            "limit_max": run["limit"], "peak_alive": run["max_running"], "peak_sampled": run["max_running"],
            "overload_starts": run["starts_over_limit"], "duplicate_executions": run["creates"] - run["jobs_total"],
            "rest_active": run["at_rest"]["outstanding"], "rest_cpu": sum(b["reserved"]["nano_cpus"] for b in buses),
            "rest_mem": sum(b["reserved"]["memory_bytes"] for b in buses), "rest_queued": run["at_rest"]["queued"],
        }
        for metric, value in values.items():
            rows.append({"arm": "legacy-depot", "phase": phase, "rep": 0, "metric": metric, "value": value})
    return rows


def protocol_came_first(root, protocol, logs):
    problems = []

    def git(*args):
        done = subprocess.run(["git", "-C", root, *args], capture_output=True, text=True)
        return done.returncode, done.stdout.strip()

    def added(path):
        code, out = git("log", "--diff-filter=A", "--format=%H", "--", os.path.relpath(path, root))
        return out.splitlines()[-1] if code == 0 and out else None

    first = added(protocol)
    if not first:
        return ["the protocol file is not in the history of " + root]
    for log in logs:
        when = added(log)
        if not when:
            problems.append(os.path.basename(log) + " is not committed")
        elif when == first or git("merge-base", "--is-ancestor", first, when)[0] != 0:
            problems.append(os.path.basename(log) + " was not committed after the protocol")
    return problems


def total(values, metric):
    kind = max if metric not in SUMMED else sum
    return kind(values) if values else 0


def evaluate(rows, protocol, protocol_sha, golden):
    rows = rows + golden
    cells = {}
    for row in rows:
        cells.setdefault((row["arm"], row["phase"]), {}).setdefault(row["rep"], {})[row["metric"]] = row["value"]
    causes = []
    table = []
    arms_seen = {arm for arm, _ in cells}
    for (arm, phase), reps in sorted(cells.items()):
        if arm in ("protocol", "control", "gate"):
            continue
        for metric in sorted({m for rep in reps.values() for m in rep}):
            values = [rep[metric] for rep in reps.values() if metric in rep and isinstance(rep[metric], int)]
            if values:
                table.append({"arm": arm, "phase": phase, "metric": metric, "value": total(values, metric), "reps": len(reps)})

    gate = cells.get(("gate", "cases"), {})
    gate_false = sum(1 for rep in gate.values() for key, value in rep.items() if key.startswith("case:") and value.startswith("rejected:holds"))
    gate_unchecked = sum(rep.get("unchecked", 0) for rep in gate.values())
    figures = {}
    for arm, phases in CANDIDATES.items():
        if arm not in arms_seen:
            causes.append({"arm": arm, "metric": "arm_not_run", "value": 0, "id": "-"})
            continue
        sums = dict.fromkeys(["overload_starts", "duplicate_executions", "leaks", "false_passes", "unsafe_fallbacks", "unknown", "failed",
                              "peak_alive_over_limit", "valid_checks_minus_workload_jobs", "rest_not_zero", "accounting_gap"], 0)
        reps_run = []
        for phase in phases:
            reps = cells.get((arm, phase))
            if not reps:
                causes.append({"arm": arm, "metric": "phase_not_run", "value": 0, "id": phase})
                continue
            reps_run.append(len(reps))
            for rep in reps.values():
                for metric in ["overload_starts", "duplicate_executions", "leaks", "false_passes", "unsafe_fallbacks", "unknown", "failed"]:
                    sums[metric] += rep.get(metric, 0)
                sums["peak_alive_over_limit"] = max(sums["peak_alive_over_limit"], max(0, max(rep.get("peak_alive", 0), rep.get("peak_sampled", 0)) - rep.get("limit_max", 0)))
                sums["valid_checks_minus_workload_jobs"] += abs(rep.get("valid_checks", 0) - rep.get("workload_jobs", 0))
                sums["rest_not_zero"] += sum(1 for name in REST if rep.get(name, 0) != 0)
                sums["accounting_gap"] += abs(rep.get("submissions", 0) - rep.get("admitted", 0) - rep.get("refused", 0))
                sums["accounting_gap"] += abs(rep.get("admitted", 0) - rep.get("finished", 0) - rep.get("failed", 0) - rep.get("unknown", 0))
        sums["false_passes"] += gate_false
        sums["repetitions_run"] = min(reps_run) if reps_run else 0
        sums["gate_samples_not_checked"] = gate_unchecked
        figures[arm] = sums
    if not gate:
        causes.append({"arm": "gate", "metric": "gate_not_run", "value": 0, "id": "-"})
    actual = [cells.get(("protocol", "-"), {}).get(0, {}).get("sha256")]
    if actual[0] != protocol_sha:
        causes.append({"arm": "protocol", "metric": "protocol_sha256", "value": str(actual[0]), "id": "-"})
    for control, name in [("gate", "always_holds_caught"), ("overload", "overload_seen")]:
        if cells.get(("control", control), {}).get(0, {}).get(name) != 1:
            causes.append({"arm": "control", "metric": "negative_control", "value": 0, "id": name})

    verdicts = []
    failed_counts = False
    for spec in protocol:
        if spec["line"] == "functional":
            for arm, sums in figures.items():
                value = sums[spec["metric"]]
                ok = OPS[spec["op"]](value, float(spec["value"]) if "." in spec["value"] else int(spec["value"]))
                verdicts.append({"id": spec["id"], "line": "functional", "arm": arm, "metric": spec["metric"], "value": value, "verdict": "PASS" if ok else "FAIL"})
                if not ok:
                    failed_counts = True
                    causes.append({"arm": arm, "metric": spec["metric"], "value": value, "id": spec["id"]})
        elif spec["line"] == "timed":
            verdicts.append({"id": spec["id"], "line": "timed", "arm": spec["arms"], "metric": spec["metric"], "value": "", "verdict": "UNPROVEN"})
        else:
            verdicts.append({"id": spec["id"], "line": "reference", "arm": "reference", "metric": spec["metric"], "value": "", "verdict": "REPORTED"})
    missing = [c for c in causes if c["metric"] in ("arm_not_run", "phase_not_run", "gate_not_run", "protocol_sha256", "negative_control")]
    rung = cells.get(("rigyard-offrig", "meta"), {}).get(0, {}).get("rung")
    if failed_counts:
        f_line = "FAIL: " + ", ".join(sorted({"%s %s" % (c["arm"], c["metric"]) for c in causes if c["metric"] not in ("arm_not_run", "phase_not_run", "gate_not_run", "protocol_sha256", "negative_control")}))
    elif missing:
        f_line = "UNPROVEN: " + ", ".join(sorted({"%s %s %s" % (c["arm"], c["metric"], c["id"]) for c in missing}))
    elif str(rung) in ("1", "2"):
        f_line = "PASS"
    else:
        f_line = "UNPROVEN (local half PASS, remote half UNPROVEN: the far end was the rung %s fake, no real worker ran, see #879 and #882)" % rung
    arms_missing = [arm for arm in REFERENCES if arm not in arms_seen]
    return {"table": table, "verdicts": verdicts, "causes": causes, "blocked": bool(causes), "f_line": f_line, "figures": figures,
            "references_missing": arms_missing, "rung": rung}


def render(result, protocol_sha, logs, problems):
    out = ["# RY-15 functional pilot report", "", "Protocol sha256 `%s`. Logs: %s." % (protocol_sha, ", ".join(logs) or "none"), ""]
    out.append("Rollout: **%s**." % ("BLOCKED" if result["blocked"] else "not blocked"))
    out.append("Functional line of gate F: **%s**." % result["f_line"])
    out.append("")
    gating = ["overload_starts", "duplicate_executions", "leaks", "false_passes", "unsafe_fallbacks"]
    found = []
    for arm in REFERENCES:
        counts = {}
        for r in result["table"]:
            if r["arm"] == arm and r["metric"] in gating:
                counts[r["metric"]] = counts.get(r["metric"], 0) + r["value"]
        named = ", ".join("%s %d" % (m, v) for m, v in sorted(counts.items()) if v)
        if named:
            found.append("%s: %s" % (arm, named))
    out.append("Only %s gate. The reference arms (%s) are reported and never gate (protocol R01): %s." % (
        " and ".join(CANDIDATES), ", ".join(REFERENCES), "; ".join(found) if found else "nothing above zero"))
    out.append("Every PASS and FAIL below rests on %s." % (", ".join(logs) or "no log"))
    out.append("")
    if result["causes"]:
        out.append("Causes:")
        out.extend("- %(arm)s %(metric)s %(id)s: %(value)s" % c for c in result["causes"])
        out.append("")
    if problems:
        out.append("Order of commits:")
        out.extend("- " + p for p in problems)
        out.append("")
    columns = ["submissions", "admitted", "refused", "finished", "failed", "unknown", "valid_checks", "workload_jobs", "peak_alive", "peak_sampled",
               "limit_max", "overload_starts", "duplicate_executions", "leaks", "false_passes", "unsafe_fallbacks"]
    out.append("Counts per arm and phase, summed over the repetitions (peaks and the limit are the largest seen):")
    out.append("")
    out.append("| arm | phase | reps | " + " | ".join(columns) + " |")
    out.append("|" + "---|" * (len(columns) + 3))
    keys = sorted({(r["arm"], r["phase"]) for r in result["table"]})
    for arm, phase in keys:
        mine = {r["metric"]: r["value"] for r in result["table"] if r["arm"] == arm and r["phase"] == phase}
        reps = next(r["reps"] for r in result["table"] if r["arm"] == arm and r["phase"] == phase)
        out.append("| %s | %s | %d | " % (arm, phase, reps) + " | ".join(str(mine.get(c, "n/a")) for c in columns) + " |")
    out.append("")
    out.append("Ledger values at rest, largest over the repetitions (all must be 0 for a candidate):")
    out.append("")
    out.append("| arm | phase | " + " | ".join(REST) + " |")
    out.append("|" + "---|" * (len(REST) + 2))
    for arm, phase in keys:
        mine = {r["metric"]: r["value"] for r in result["table"] if r["arm"] == arm and r["phase"] == phase}
        out.append("| %s | %s | " % (arm, phase) + " | ".join(str(mine.get(c, "n/a")) for c in REST) + " |")
    out.append("")
    out.append("Verdicts against protocol.csv:")
    out.append("")
    out.append("| row | line | arm | metric | value | verdict |")
    out.append("|---|---|---|---|---|---|")
    out.extend("| %(id)s | %(line)s | %(arm)s | %(metric)s | %(value)s | %(verdict)s |" % v for v in result["verdicts"])
    if result["references_missing"]:
        out.append("")
        out.append("Reference arms not run: " + ", ".join(result["references_missing"]) + ". They are UNPROVEN.")
    return "\n".join(out) + "\n"


def write_csv(path, header, rows):
    with open(path, "w", encoding="utf-8", newline="") as fh:
        writer = csv.writer(fh, lineterminator="\n")
        writer.writerow(header)
        writer.writerows(rows)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--protocol", required=True)
    parser.add_argument("--golden", required=True)
    parser.add_argument("--logs", nargs="+", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--git-root")
    args = parser.parse_args()
    rows = []
    for log in args.logs:
        with open(log, encoding="utf-8", errors="replace") as fh:
            rows += parse_rows(fh.read())
    protocol_sha = sha256_file(args.protocol)
    result = evaluate(rows, load_protocol(args.protocol), protocol_sha, golden_rows(args.golden))
    problems = protocol_came_first(args.git_root, args.protocol, args.logs) if args.git_root else []
    if problems:
        result["blocked"] = True
        result["causes"].append({"arm": "protocol", "metric": "committed_before_run", "value": "; ".join(problems), "id": "-"})
    os.makedirs(args.out, exist_ok=True)
    write_csv(os.path.join(args.out, "runs.csv"), ["arm", "phase", "rep", "metric", "value"],
              [[r["arm"], r["phase"], r["rep"], r["metric"], r["value"]] for r in rows + golden_rows(args.golden)])
    write_csv(os.path.join(args.out, "summary.csv"), ["arm", "phase", "metric", "value", "reps"],
              [[r["arm"], r["phase"], r["metric"], r["value"], r["reps"]] for r in result["table"]])
    write_csv(os.path.join(args.out, "verdicts.csv"), ["id", "line", "arm", "metric", "value", "verdict"],
              [[v["id"], v["line"], v["arm"], v["metric"], v["value"], v["verdict"]] for v in result["verdicts"]])
    with open(os.path.join(args.out, "report.md"), "w", encoding="utf-8") as fh:
        fh.write(render(result, protocol_sha, [os.path.basename(p) for p in args.logs], problems))
    print("rollout " + ("BLOCKED" if result["blocked"] else "not blocked"))
    print("functional line of F: " + result["f_line"])
    for cause in result["causes"]:
        print("cause: %(arm)s %(metric)s %(id)s %(value)s" % cause)
    sys.exit(1 if result["blocked"] else 0)


if __name__ == "__main__":
    main()
