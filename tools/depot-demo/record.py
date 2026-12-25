import codecs
import fcntl
import json
import os
import pty
import re
import select
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import termios
import time

HERE = os.path.dirname(os.path.abspath(__file__))
COLS, ROWS = 118, 32

KEYS = json.load(open(os.path.join(HERE, "keys.json")))
DURATION = KEYS["duration"]
SCHEDULE = KEYS["keys"]
MAX_WAIT = KEYS.get("max_wait", 3)
ANSI = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07]*\x07")

SEQUENCES = {
    "up": b"\x1b[A",
    "down": b"\x1b[B",
    "right": b"\x1b[C",
    "left": b"\x1b[D",
    "enter": b"\r",
    "esc": b"\x1b",
    "tab": b"\t",
    "space": b" ",
}


def listening_port(portfile):
    for _ in range(100):
        try:
            text = open(portfile).read().strip()
            if text:
                return int(text)
        except FileNotFoundError:
            pass
        time.sleep(0.05)
    raise SystemExit("the stand-in coordinator did not start")


def peers_of(pid):
    inodes = set()
    for entry in os.listdir("/proc/%d/fd" % pid):
        target = os.readlink("/proc/%d/fd/%s" % (pid, entry))
        if target.startswith("socket:["):
            inodes.add(target[8:-1])
    found = []
    for line in open("/proc/net/tcp").read().splitlines()[1:]:
        fields = line.split()
        if fields[9] in inodes:
            address, port = fields[2].split(":")
            found.append("%s:%d" % (socket.inet_ntoa(bytes.fromhex(address)[::-1]), int(port, 16)))
    return found


def main(binary, command, out_cast, out_check):
    work = tempfile.mkdtemp(prefix="depot-demo.")
    home = os.path.join(work, "home")
    os.makedirs(home)
    portfile = os.path.join(work, "port")
    reqlog = os.path.join(work, "requests.log")
    token = os.path.join(work, "token")
    with open(token, "w") as out:
        out.write("stand-in-token-not-a-secret\n")
    os.chmod(token, 0o600)
    server = subprocess.Popen([sys.executable, os.path.join(HERE, "server.py"), portfile, reqlog], cwd=HERE)
    child = None
    fd = None
    try:
        port = listening_port(portfile)
        config = os.path.join(work, "depot.toml")
        with open(config, "w") as out:
            out.write('[client]\nurl = "http://127.0.0.1:%d"\ntoken_file = "%s"\n' % (port, token))
        env = {
            "PATH": "/usr/bin:/bin",
            "HOME": home,
            "XDG_CONFIG_HOME": os.path.join(home, ".config"),
            "TMPDIR": work,
            "TERM": "xterm-256color",
            "COLORTERM": "truecolor",
            "LANG": "C.UTF-8",
            "DEPOT_CONFIG": config,
        }
        pid, fd = pty.fork()
        if pid == 0:
            os.chdir(home)
            fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", ROWS, COLS, 0, 0))
            try:
                os.execve(binary, [binary] + command, env)
            except OSError as error:
                os.write(2, ("cannot start %s: %s\n" % (binary, error)).encode())
                os._exit(127)
        child = pid
        start = time.time()
        decoder = codecs.getincrementaldecoder("utf-8")("replace")
        events = []
        pending = sorted(SCHEDULE, key=lambda k: k[0])
        checked = False
        seen = ""
        peers = []
        while True:
            now = time.time() - start
            if now >= DURATION:
                break
            while pending and pending[0][0] <= now:
                waits = pending[0][2] if len(pending[0]) > 2 else None
                if waits and waits not in seen and now < pending[0][0] + MAX_WAIT:
                    break
                name = pending.pop(0)[1]
                seen = ""
                os.write(fd, SEQUENCES.get(name, name.encode()))
            if not checked and now > 1.0:
                checked = True
                peers = peers_of(pid)
            ready, _, _ = select.select([fd], [], [], 0.02)
            if ready:
                try:
                    data = os.read(fd, 65536)
                except OSError:
                    break
                if not data:
                    break
                text = decoder.decode(data)
                seen += ANSI.sub("", text)
                events.append([round(time.time() - start, 3), "o", text])
        with open(out_cast, "w") as out:
            out.write(json.dumps({"version": 2, "width": COLS, "height": ROWS, "env": {"TERM": "xterm-256color"}}) + "\n")
            for event in events:
                out.write(json.dumps(event) + "\n")
        requests = open(reqlog).read().splitlines()
        callers = sorted({line.split(" ", 1)[0] for line in requests})
        outside = [p for p in peers if not p.startswith("127.0.0.1:%d" % port)]
        with open(out_check, "w") as out:
            out.write("configured coordinator: http://127.0.0.1:%d\n" % port)
            out.write("client sockets: %s\n" % (peers or "none seen"))
            out.write("coordinator saw %d requests from %s\n" % (len(requests), callers))
            out.write("verdict: %s\n" % ("only the stand-in" if peers and not outside and callers == ["127.0.0.1"] else "UNEXPECTED"))
        if outside or not peers:
            raise SystemExit("the client talked to something other than the stand-in: %s" % outside)
    finally:
        if fd is not None:
            os.close(fd)
        if child:
            try:
                os.kill(child, signal.SIGTERM)
                for _ in range(20):
                    if os.waitpid(child, os.WNOHANG)[0]:
                        break
                    time.sleep(0.1)
                else:
                    os.kill(child, signal.SIGKILL)
                    os.waitpid(child, 0)
            except (ProcessLookupError, ChildProcessError):
                pass
        server.terminate()
        server.wait()
        shutil.rmtree(work, ignore_errors=True)


main(sys.argv[3], sys.argv[4:], sys.argv[1], sys.argv[2])
