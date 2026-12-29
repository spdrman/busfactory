#!/usr/bin/env python3
import json
import sys

SEED = 20261228
PIN = {
    "depot_commit": "a773aaf17ece85e9f49323e526e1b73f50576d1f",
    "toolchain": "1.89.0",
    "python": "3.11",
}
PROJECTS = {
    "A": {"fixture": "small", "crates": 3, "mem_mb": 1024, "ticks": [2, 3, 4]},
    "B": {"fixture": "large", "crates": 12, "mem_mb": 3072, "ticks": [6, 9, 12]},
}
JOBS_PER_CLIENT = 3
CLIENTS = 20
REDUCE_AFTER_DONE = 6


def lcg(state):
    return (state * 6364136223846793005 + 1442695040888963407) % (1 << 64)


def build():
    state = SEED
    clients = []
    for n in range(CLIENTS):
        project = "A" if n % 2 == 0 else "B"
        spec = PROJECTS[project]
        jobs = []
        for k in range(JOBS_PER_CLIENT):
            state = lcg(state)
            ticks = spec["ticks"][(state >> 33) % len(spec["ticks"])]
            jobs.append({
                "job": "c%02d-%d" % (n + 1, k + 1),
                "step": ["check", "test", "test-all"][k],
                "ticks": ticks,
                "mem_mb": spec["mem_mb"],
            })
        clients.append({"client": "c%02d" % (n + 1), "project": project, "jobs": jobs})
    return {
        "name": "rigyard-ry01-20-client-trace",
        "pins": PIN,
        "seed": SEED,
        "fixture_digests": {
            "large": "18ba173fcb64c4e2be65de9453c1bbbb4d71ed3b0b39bfadc6667bc0769f653b",
            "small": "e948f8ff081105513b30c4b7876b41e034edad7d692fdc0469318a6d93de8278",
        },
        "projects": PROJECTS,
        "phases": {
            "two_slots": {"limit": 2},
            "one_slot": {"limit": 1},
            "reduce": {"limit": 2, "lower_to": 1, "after_jobs_done": REDUCE_AFTER_DONE},
        },
        "clients": clients,
    }


def main():
    text = json.dumps(build(), indent=1, sort_keys=True) + "\n"
    if len(sys.argv) > 1:
        with open(sys.argv[1], "w", encoding="utf-8") as fh:
            fh.write(text)
    else:
        sys.stdout.write(text)


if __name__ == "__main__":
    main()
