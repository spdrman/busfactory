import json
import math
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

from scenario import BUSES, GIB, NANO, PASSENGERS

LOCK = threading.Lock()
CLOCK = {"t0": None}
REQUEST_LOG = sys.argv[2]
PROTOCOL_HEADER = "depot-protocol"
PROTOCOL_VERSION = 3


def now_s():
    with LOCK:
        if CLOCK["t0"] is None:
            CLOCK["t0"] = time.time()
        return time.time() - CLOCK["t0"]


def epoch_ms(offset_s):
    return int((CLOCK["t0"] + offset_s) * 1000)


def state_of(passenger, t):
    if t < passenger["created"]:
        return None
    if passenger["finished"] is not None and t >= passenger["finished"]:
        return "succeeded" if passenger["outcome"][0] == "succeeded" else "failed"
    if passenger["started"] is not None and t >= passenger["started"]:
        return "running"
    if passenger["starting"] is not None and t >= passenger["starting"]:
        return "starting"
    if passenger["reason"] and passenger["reason"].startswith("waiting for 4 CPUs"):
        return "pending_capacity"
    return "queued"


def request_body(passenger):
    return {
        "argv": passenger["argv"],
        "cwd": ".",
        "image": passenger["image"],
        "resources": {"nano_cpus": passenger["cpus"] * NANO, "memory_bytes": passenger["mem"] * GIB},
        "platform": {"arch": passenger["arch"]},
        "queue_timeout_seconds": 600,
        "execution_timeout_seconds": 1800,
        "pids_limit": 1024,
        "env": {},
        "parcels": [],
        "idempotency_key": "demo-" + passenger["short"],
        "luggage": None,
        "profile": "ci",
        "project": passenger["project"],
        "driver": "ci",
    }


def status_body(passenger, t):
    state = state_of(passenger, t)
    placed = state in ("starting", "running", "succeeded", "failed")
    outcome = None
    if state in ("succeeded", "failed"):
        kind, code = passenger["outcome"]
        outcome = {
            "outcome": "succeeded" if kind == "succeeded" else "command_failed",
            "command_exit_code": code,
            "error_code": None,
            "oom": "none",
        }
    trip = {
        "id": passenger["id"][:-4] + "ffff",
        "number": 1,
        "state": state,
        "bus_id": passenger["bus"] if placed else None,
        "created_at_ms": epoch_ms(passenger["created"]),
        "started_at_ms": epoch_ms(passenger["started"]) if placed and passenger["started"] <= t else None,
        "finished_at_ms": epoch_ms(passenger["finished"]) if outcome else None,
        "outcome": outcome,
    }
    if outcome:
        trip["peak_memory_bytes"] = int(passenger["mem"] * GIB * 0.62)
        trip["cpu_usec"] = int((passenger["finished"] - passenger["started"]) * passenger["cpus"] * 640_000)
    reason = None if placed or state in ("succeeded", "failed") else passenger["reason"]
    body = {
        "id": passenger["id"],
        "state": state,
        "reason": reason,
        "trip": trip,
        "request": request_body(passenger),
        "principal": "ci",
        "created_at_ms": epoch_ms(passenger["created"]),
        "updated_at_ms": epoch_ms(min(t, passenger["finished"] if passenger["finished"] is not None else t)),
    }
    if state in ("queued", "pending_capacity"):
        body["placement"] = {"queue_position": 1, "buses": []}
    return body


def visible(t):
    shown = [p for p in PASSENGERS if state_of(p, t) is not None]
    return sorted(shown, key=lambda p: -p["created"])


def bus_body(spec, t):
    name, arch, cpus, mem, cpu_model, disk_kind = spec
    aboard = [
        p for p in PASSENGERS
        if p["bus"] == name and state_of(p, t) in ("starting", "running")
    ]
    used_cpu = sum(p["cpus"] for p in aboard)
    used_mem = sum(p["mem"] for p in aboard)
    phase = sum(map(ord, name))
    wobble = 4 * math.sin(t * 1.3 + phase) + 3 * math.sin(t * 0.7 + phase * 2)
    busy = max(3, min(97, round(100 * used_cpu / cpus * 0.92 + wobble)))
    return {
        "id": name,
        "hostname": name,
        "platform": {"arch": arch},
        "eligible": True,
        "ineligible_reasons": [],
        "availability": "ready",
        "total": {"nano_cpus": cpus * NANO, "memory_bytes": mem * GIB},
        "reserved": {"nano_cpus": used_cpu * NANO, "memory_bytes": used_mem * GIB},
        "observed_at_ms": epoch_ms(t),
        "hardware": {
            "cpu": {"model": cpu_model, "cores": cpus, "threads": cpus * 2 if arch == "amd64" else cpus},
            "memory": {"bytes": mem * GIB, "kind": "DDR5" if arch == "amd64" else "LPDDR5"},
            "storage": [{"name": "disk0", "kind": disk_kind, "bytes": 1000 * 10**9}],
            "kernel": "6.8.0",
            "arch": "x86_64" if arch == "amd64" else "aarch64",
        },
        "engine": {"version": "29.1.0", "os": "linux", "arch": arch},
        "disk": {"budget": 400 * 10**9, "reserved": used_mem * GIB // 2, "free": (610 - 7 * len(aboard)) * 10**9, "total": 1000 * 10**9},
        "load": {
            "cpu_pct": max(0, busy // 6),
            "io_pct": max(0, round(2 + 5 * len(aboard) + 2 * math.sin(t + phase))),
            "memory_pct": 0,
            "load1_x100": int(used_cpu * 85 + 20 * (1 + math.sin(t * 0.5 + phase))),
            "cpu_busy_pct": busy,
        },
    }


def buses_body(t):
    items = [bus_body(spec, t) for spec in BUSES]
    now = {
        "nano_cpus": sum(b["reserved"]["nano_cpus"] for b in items),
        "memory_bytes": sum(b["reserved"]["memory_bytes"] for b in items),
    }
    return {
        "buses": items,
        "observed_at_ms": epoch_ms(t),
        "backend_healthy": True,
        "backend_error": None,
        "gone": [],
        "fleet_now": now,
        "fleet_peak_24h": {"nano_cpus": 58 * NANO, "memory_bytes": 214 * GIB},
    }


def log_chunks(passenger, t):
    base = passenger["started"]
    chunks = [(i, stream, text, base + offset) for i, (offset, stream, text) in enumerate(passenger["lines"], start=1)]
    return [c for c in chunks if c[3] <= t]


def log_page(passenger, t, cursor):
    state = state_of(passenger, t)
    ready = log_chunks(passenger, t) if state in ("running", "succeeded", "failed") else []
    fresh = [c for c in ready if c[0] > cursor]
    total = len(passenger["lines"])
    done = state in ("succeeded", "failed") and len(ready) == total
    return {
        "chunks": [{"seq": s, "stream": st, "data": d, "at_ms": epoch_ms(a)} for s, st, d, a in fresh],
        "next_cursor": fresh[-1][0] if fresh else cursor,
        "eof": done and (not fresh or fresh[-1][0] == total),
        "truncated": False,
    }


def error_body(code, message):
    return {"code": code, "message": message, "retryable": False, "correlation_id": "demo"}


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        with open(REQUEST_LOG, "a") as out:
            out.write("%s %s\n" % (self.client_address[0], self.requestline))

    def reply(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        t = now_s()
        if self.headers.get(PROTOCOL_HEADER) != str(PROTOCOL_VERSION):
            return self.reply(400, error_body("invalid_argument", "%s must be %d" % (PROTOCOL_HEADER, PROTOCOL_VERSION)))
        url = urlparse(self.path)
        query = parse_qs(url.query)
        parts = [p for p in url.path.split("/") if p]
        if parts[:1] != ["v1"]:
            return self.reply(404, error_body("not_found", "no such path"))
        parts = parts[1:]
        if parts == ["buses"]:
            return self.reply(200, buses_body(t))
        if parts == ["passengers"]:
            return self.reply(200, {"passengers": [status_body(p, t) for p in visible(t)], "next_cursor": None, "observed_at_ms": epoch_ms(t)})
        if len(parts) >= 2 and parts[0] == "passengers":
            match = [p for p in PASSENGERS if p["id"] == parts[1] and state_of(p, t) is not None]
            if not match:
                return self.reply(404, error_body("not_found", "no such passenger"))
            passenger = match[0]
            if len(parts) == 2:
                return self.reply(200, status_body(passenger, t))
            if parts[2] == "logs":
                cursor = int(query.get("cursor", ["0"])[0])
                return self.reply(200, log_page(passenger, t, cursor))
            if parts[2] == "parcels":
                done = state_of(passenger, t) == "succeeded"
                return self.reply(200, {"parcels": passenger["parcels"] if done else []})
        return self.reply(404, error_body("not_found", "no such path"))


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    with open(sys.argv[1], "w") as out:
        out.write(str(server.server_address[1]))
    server.serve_forever()


main()
