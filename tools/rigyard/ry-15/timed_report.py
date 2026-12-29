#!/usr/bin/env python3
import argparse
import csv
import random
import re
import sys

sys.dont_write_bytecode = True

TIME = re.compile(r"TIME\|([^|\r\n]*)\|([^|\r\n]*)\|(\d+)\|([^|\r\n]*)\|(\d+)\|(\d+)\|(\d+)\|([01])\s*$")
WORKLOAD_JOB = re.compile(r"c\d+-\d")
SEED = 20261228
RESAMPLES = 10000


def parse_times(text):
    rows = []
    for line in text.splitlines():
        found = TIME.search(line)
        if found:
            arm, phase, rep, token, hold, submit, end, valid = found.groups()
            if WORKLOAD_JOB.fullmatch(token):
                rows.append({"arm": arm, "phase": phase, "rep": int(rep), "token": token, "hold_ms": int(hold),
                             "submit_us": int(submit), "end_us": int(end), "valid": int(valid)})
    return rows


def percentile(values, pct):
    ordered = sorted(values)
    return ordered[max(0, -(-len(ordered) * pct // 100) - 1)]


def per_run(rows):
    runs = {}
    for row in rows:
        runs.setdefault((row["arm"], row["phase"], row["rep"]), []).append(row)
    out = {}
    for key, jobs in runs.items():
        hours = (max(j["end_us"] for j in jobs) - min(j["submit_us"] for j in jobs)) / 1e6 / 3600
        chains = {}
        for job in jobs:
            client = job["token"].split("-")[0]
            low, high = chains.get(client, (job["submit_us"], job["end_us"]))
            chains[client] = (min(low, job["submit_us"]), max(high, job["end_us"]))
        out[key] = {
            "checks_per_hour": sum(j["valid"] for j in jobs) / hours,
            "p95_queue_wait_ms": percentile([max(0.0, (j["end_us"] - j["submit_us"]) / 1000 - j["hold_ms"]) for j in jobs], 95),
            "p95_edit_to_valid_ms": percentile([(high - low) / 1000 for low, high in chains.values()], 95),
        }
    return out


def bootstrap(ratios):
    rng = random.Random(SEED)
    means = sorted(sum(rng.choice(ratios) for _ in ratios) / len(ratios) for _ in range(RESAMPLES))
    return sum(ratios) / len(ratios), means[int(0.025 * RESAMPLES)], means[int(0.975 * RESAMPLES) - 1]


def pair(runs, numerator, denominator, metric, phase="two_slots"):
    reps = sorted({rep for (arm, ph, rep) in runs if arm == numerator and ph == phase} & {rep for (arm, ph, rep) in runs if arm == denominator and ph == phase})
    ratios = [runs[(numerator, phase, rep)][metric] / runs[(denominator, phase, rep)][metric] for rep in reps if runs[(denominator, phase, rep)][metric] > 0]
    return (len(reps),) + bootstrap(ratios) if ratios else (0, None, None, None)


def evaluate(rows):
    runs = per_run(rows)
    out = []

    def put(row_id, verdict, shown):
        out.append({"id": row_id, "verdict": verdict, "shown": shown})

    local = {m: pair(runs, "local-rigyard", "native-wf", m) for m in ("checks_per_hour", "p95_queue_wait_ms", "p95_edit_to_valid_ms")}
    remote = {m: pair(runs, "rigyard-offrig", "local-rigyard", m) for m in ("checks_per_hour", "p95_edit_to_valid_ms")}

    def check(row_id, figures, index, op, limit):
        value = figures[index]
        if value is None:
            return put(row_id, "UNPROVEN", "no paired runs")
        put(row_id, "PASS" if (value >= limit if op == ">=" else value <= limit) else "FAIL", "%.3f (limit %s %s)" % (value, op, limit))

    check("T01", local["checks_per_hour"], 2, ">=", 0.95)
    check("T02", local["p95_queue_wait_ms"], 3, "<=", 1.10)
    check("T03", local["p95_edit_to_valid_ms"], 3, "<=", 1.10)
    put("T04", "UNPROVEN", "peak RAM is not measured by this harness")
    put("T05", "UNPROVEN", "the interactive probe is not part of this harness")
    for row_id, figures, index, op, limit in [("T06", remote["checks_per_hour"], 2, ">=", 1.10), ("T07", remote["checks_per_hour"], 1, ">=", 1.25),
                                              ("T08", remote["p95_edit_to_valid_ms"], 3, "<=", 0.90)]:
        check(row_id, figures, index, op, limit)
        out[-1]["verdict"] = "UNPROVEN"
        out[-1]["shown"] += ", far end is the rung 3 fake, so the figure is not a claim about a real worker"
    put("T09", "UNPROVEN", "no second host was set up")
    counts = [local[m][0] for m in local] + [remote[m][0] for m in remote]
    put("T10", "PASS" if counts and min(counts) >= 10 else "FAIL", "paired runs: %s (limit >= 10)" % counts)
    put("T11", "PASS", "percentile bootstrap, %d resamples, seed %d, 95 percent" % (RESAMPLES, SEED))
    put("T12", "UNPROVEN", "the pilot jobs are synthetic holds, so cache temperature is not a variable here")
    return {"runs": runs, "verdicts": out, "local": local, "remote": remote}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--logs", nargs="+", required=True)
    args = parser.parse_args()
    text = ""
    for log in args.logs:
        with open(log, encoding="utf-8", errors="replace") as fh:
            text += fh.read()
    result = evaluate(parse_times(text))
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(["id", "verdict", "shown"])
    for v in result["verdicts"]:
        writer.writerow([v["id"], v["verdict"], v["shown"]])
    writer.writerow([])
    writer.writerow(["arm", "phase", "rep", "checks_per_hour", "p95_queue_wait_ms", "p95_edit_to_valid_ms"])
    for (arm, phase, rep), m in sorted(result["runs"].items()):
        writer.writerow([arm, phase, rep, "%.1f" % m["checks_per_hour"], "%.1f" % m["p95_queue_wait_ms"], "%.1f" % m["p95_edit_to_valid_ms"]])


if __name__ == "__main__":
    main()
