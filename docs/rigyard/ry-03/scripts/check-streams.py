import json
import sys


def main():
    lines = int(sys.argv[1])
    directory = sys.argv[2]
    problems = []
    with open(directory + "/stdout.txt", encoding="utf-8") as handle:
        out = handle.read()
    with open(directory + "/stderr.txt", encoding="utf-8") as handle:
        err = handle.read()
    out_seq = [int(line.split()[1]) for line in out.splitlines() if line.startswith("OUT ")]
    err_seq = [int(line.split()[1]) for line in err.splitlines() if line.startswith("ERR ")]
    if out_seq != list(range(lines)):
        problems.append("stdout sequence is not 0..%d (got %d lines)" % (lines - 1, len(out_seq)))
    if err_seq != list(range(lines)):
        problems.append("stderr sequence is not 0..%d (got %d lines)" % (lines - 1, len(err_seq)))
    intact = sum(1 for line in out.splitlines() if line.startswith("OUT ") and line.endswith("ünï🦀"))
    if intact != lines:
        problems.append("multi-byte text damaged on %d lines" % (lines - intact))
    replacement = out.count(chr(0xFFFD))
    if replacement < 1:
        problems.append("invalid bytes did not become U+FFFD")
    if "RY03-DONE" not in out:
        problems.append("RY03-DONE missing from stdout")
    kinds = []
    with open(directory + "/stream.ndjson", encoding="utf-8", errors="replace") as handle:
        for line in handle:
            try:
                kinds.append(json.loads(line)["type"])
            except (ValueError, KeyError):
                problems.append("unparsable NDJSON line")
    first_output = min((i for i, k in enumerate(kinds) if k in ("stdout", "stderr")), default=None)
    if "run_start" not in kinds or kinds[-1] not in ("run_complete", "error"):
        problems.append("run_start missing or last event is not terminal")
    elif first_output is not None and kinds.index("run_start") > first_output:
        problems.append("output before run_start")
    print("stdout lines %d, stderr lines %d, replacement chars %d, events %d" % (len(out_seq), len(err_seq), replacement, len(kinds)))
    print("cross-stream order is not asserted: stdout and stderr are separate pipes")
    for problem in problems:
        print("PROBLEM " + problem)
    return 1 if problems else 0


sys.exit(main())
