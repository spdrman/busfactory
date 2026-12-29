import argparse
import json
import sys

TERMINAL = ("run_complete", "error")
AFTER_START = ("stdout", "stderr", "oom_event", "writeback_complete")


def load(path):
    events = []
    bad = []
    with open(path, encoding="utf-8", errors="replace") as handle:
        for number, line in enumerate(handle, 1):
            line = line.strip()
            if not line:
                continue
            try:
                event = json.loads(line)
            except ValueError:
                bad.append(number)
                continue
            if not isinstance(event, dict) or "type" not in event:
                bad.append(number)
                continue
            events.append(event)
    return events, bad


def classify(events, bad, process_exit):
    kinds = [event["type"] for event in events]
    terminal_index = next((i for i, kind in enumerate(kinds) if kind in TERMINAL), None)
    result = {
        "class": None,
        "process_exit": process_exit,
        "terminal_exit": None,
        "error_code": None,
        "events": len(events),
        "unparsable_lines": bad,
        "problems": [],
    }
    if terminal_index is None:
        result["class"] = "NO_TERMINAL_EVENT"
        return result
    terminal = events[terminal_index]
    error = terminal.get("error")
    result["terminal_exit"] = terminal.get("exit_code")
    result["error_code"] = error.get("code") if isinstance(error, dict) else None
    start_index = kinds.index("run_start") if "run_start" in kinds else None
    for index, kind in enumerate(kinds):
        if kind in AFTER_START and (start_index is None or index < start_index):
            result["problems"].append("%s at event %d before run_start" % (kind, index))
        if index > terminal_index and kind in AFTER_START:
            result["problems"].append("%s at event %d after the terminal event" % (kind, index))
    if result["problems"]:
        result["class"] = "ORDER_VIOLATION"
    elif process_exit is not None and process_exit != terminal.get("exit_code"):
        result["class"] = "EXIT_MISMATCH"
    elif result["error_code"] == "writeback_conflict":
        result["class"] = "WRITEBACK_CONFLICT"
    elif result["error_code"] is not None:
        result["class"] = "OFFRIG_ERROR"
    else:
        result["class"] = "REMOTE_EXIT"
    return result


def reassemble(events, directory):
    streams = {"stdout": [], "stderr": []}
    for event in events:
        if event["type"] in streams:
            streams[event["type"]].append(event.get("data", ""))
    for name, chunks in streams.items():
        with open("%s/%s.txt" % (directory, name), "w", encoding="utf-8") as handle:
            handle.write("".join(chunks))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("ndjson")
    parser.add_argument("--exit", type=int, dest="process_exit")
    parser.add_argument("--brief", action="store_true")
    parser.add_argument("--reassemble", metavar="DIR")
    args = parser.parse_args()
    events, bad = load(args.ndjson)
    result = classify(events, bad, args.process_exit)
    if args.reassemble:
        reassemble(events, args.reassemble)
    if args.brief:
        print("class=%s terminal_exit=%s error_code=%s" % (
            result["class"],
            "none" if result["terminal_exit"] is None else result["terminal_exit"],
            result["error_code"] or "none",
        ))
    else:
        print(json.dumps(result, sort_keys=True))
    return 0


sys.exit(main())
