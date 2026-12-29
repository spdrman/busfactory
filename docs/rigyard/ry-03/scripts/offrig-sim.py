#!/usr/bin/python3 -I
import json
import os
import sys
import time

REPLACEMENT = chr(0xFFFD)
UNKNOWN_RIG_PREFIX = "ry03-does-not-exist"


def emit(event):
    print(json.dumps(event), flush=True)


def parse(argv):
    options = {"env": {}, "rig": None, "json": None, "report": None, "command": []}
    index = 0
    while index < len(argv):
        arg = argv[index]
        if arg == "--":
            options["command"] = argv[index + 1:]
            break
        if arg == "--rig":
            index += 1
            options["rig"] = argv[index]
        elif arg == "--json=stream":
            options["json"] = "stream"
        elif arg == "--report-file":
            index += 1
            options["report"] = argv[index]
        elif arg in ("--no-daemon",):
            pass
        elif arg == "--conflict":
            index += 1
        elif arg in ("-e", "--env"):
            index += 1
            key, _, value = argv[index].partition("=")
            options["env"][key] = value
        else:
            return None
        index += 1
    return options


def finish_error(options, code, message, exit_code, sandbox):
    event = {
        "type": "error",
        "schema_version": 1,
        "exit_code": exit_code,
        "rig": options["rig"],
        "sandbox": sandbox,
        "error": {"code": code, "message": message},
    }
    emit(event)
    write_report(options, exit_code, event["error"], sandbox)
    return exit_code


def write_report(options, exit_code, error, sandbox):
    report = {
        "schema_version": 1,
        "exit_code": exit_code,
        "signal": None,
        "rig": options["rig"],
        "sandbox": sandbox,
        "error": error,
        "simulator": True,
    }
    with open(options["report"], "w", encoding="utf-8") as handle:
        json.dump(report, handle)
        handle.write("\n")


def is_down(sim_dir):
    return bool(sim_dir) and os.path.exists(os.path.join(sim_dir, "down"))


def disconnect(options, sandbox, started):
    mode = os.environ.get("RY03_SIM_DISCONNECT", "error-event")
    if mode == "truncated":
        return 125
    if mode == "killed":
        os._exit(137)
    return finish_error(options, "transport_error", "simulated transport loss", 125, sandbox if started else None)


def wait_window(seconds, sim_dir):
    deadline = time.time() + seconds
    while time.time() < deadline:
        if is_down(sim_dir):
            return False
        time.sleep(0.1)
    return True


def read_first_line(name):
    try:
        with open(name, encoding="utf-8") as handle:
            return handle.readline().rstrip("\n")
    except OSError:
        return "ABSENT"


def run(options):
    sim_dir = os.environ.get("RY03_SIM_DIR", "")
    command = " ".join(options["command"])
    env = options["env"]
    sandbox = "sim-sandbox"
    if options["rig"].startswith(UNKNOWN_RIG_PREFIX):
        return finish_error(options, "config_error", "unknown rig " + options["rig"], 125, None)
    if is_down(sim_dir):
        return disconnect(options, sandbox, False)
    emit({"type": "sync_complete", "schema_version": 1, "rig": options["rig"], "sandbox": sandbox, "sync": {}})
    emit({"type": "run_start", "schema_version": 1, "run_id": 1, "rig": options["rig"], "sandbox": sandbox, "argv": options["command"]})
    exit_code = 0
    writeback_work = None
    if "pass_identity" in command:
        for key, value in [
            ("hostname", "sim-worker"),
            ("osrelease", "sim"),
            ("pid1", "offrigd"),
            ("dockerenv", "true"),
            ("containerenv", "false"),
            ("cwd", "/work/sim"),
            ("uid", "1000"),
            ("run_id", env.get("RY03_RUN_ID", "")),
        ]:
            emit({"type": "stdout", "data": "RY03-IDENT %s=%s\n" % (key, value)})
    elif "fail_one" in command:
        emit({"type": "stdout", "data": "test fail_one ... FAILED\n"})
        exit_code = 101
    elif "heavy_output" in command:
        lines = int(env.get("RY03_HEAVY_LINES", "20000"))
        for start in range(0, lines, 500):
            stop = min(start + 500, lines)
            emit({"type": "stdout", "data": "".join("OUT %06d ünï🦀\n" % i for i in range(start, stop))})
            emit({"type": "stderr", "data": "".join("ERR %06d ünï🦀\n" % i for i in range(start, stop))})
        emit({"type": "stdout", "data": "RY03-BAD " + REPLACEMENT * 2 + " end\nRY03-DONE\n"})
    elif "slow_one" in command:
        emit({"type": "stdout", "data": "RY03-SLOW start host=sim-worker\n"})
        if not wait_window(float(env.get("RY03_SLOW_SECS", "30")), sim_dir):
            return disconnect(options, sandbox, True)
        emit({"type": "stdout", "data": "RY03-SLOW end ok=true\n"})
    elif "edit_files" in command:
        for name in ["tracked.txt", "untracked.txt", "ignored.log", "delete_me.txt", "remote_new.txt"]:
            emit({"type": "stdout", "data": "RY03-SEEN %s=%s\n" % (name, read_first_line(name))})
        emit({"type": "stdout", "data": "RY03-DONE\n"})
        writeback_work = "edit"
    elif "RY03-STARTED" in command:
        before = open("tracked.txt", encoding="utf-8").read()
        emit({"type": "stdout", "data": "RY03-STARTED\n"})
        if not wait_window(12, sim_dir):
            return disconnect(options, sandbox, True)
        writeback_work = ("conflict", before)
    elif command == "false":
        exit_code = 1
    if writeback_work is not None:
        if not wait_window(3, sim_dir):
            return disconnect(options, sandbox, True)
        if writeback_work == "edit":
            with open("tracked.txt", "a", encoding="utf-8") as handle:
                handle.write("edited-by-remote\n")
            with open("remote_new.txt", "w", encoding="utf-8") as handle:
                handle.write("created-by-remote\n")
            if os.path.exists("delete_me.txt"):
                os.remove("delete_me.txt")
        else:
            now = open("tracked.txt", encoding="utf-8").read()
            if now != writeback_work[1]:
                error = {"code": "writeback_conflict", "message": "Write-back aborted due to local edits"}
                report = {"type": "run_complete", "schema_version": 1, "exit_code": 124, "signal": None, "rig": options["rig"], "sandbox": sandbox, "error": error}
                emit(report)
                write_report(options, 124, error, sandbox)
                return 124
    report = {"type": "run_complete", "schema_version": 1, "exit_code": exit_code, "signal": None, "rig": options["rig"], "sandbox": sandbox, "error": None}
    emit(report)
    write_report(options, exit_code, None, sandbox)
    return exit_code


def main(argv):
    if argv[:1] in (["--version"], ["version"]):
        print("offrig-sim 0.0.0 (simulator, not Offrig)")
        return 0
    if argv[:2] == ["telemetry", "status"]:
        print("telemetry: not applicable (simulator)")
        return 0
    if argv[:1] != ["run"]:
        print("simulator refuses: " + " ".join(argv), file=sys.stderr)
        return 125
    options = parse(argv[1:])
    if options is None or options["rig"] is None or options["json"] != "stream" or options["report"] is None or not options["command"]:
        print("simulator refuses this argv", file=sys.stderr)
        return 125
    return run(options)


sys.exit(main(sys.argv[1:]))
