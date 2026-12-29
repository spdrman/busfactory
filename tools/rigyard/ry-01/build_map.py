#!/usr/bin/env python3
import collections
import csv
import os
import re
import sys

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import map_rules
import pub_items

FIELDS = ["id", "crate", "module", "container", "name", "kind", "file", "line", "class", "role", "ry17", "reason"]


def doc_of(repo, row):
    with open(os.path.join(repo, row["file"]), encoding="utf-8") as fh:
        lines = fh.read().split("\n")
    i = int(row["line"]) - 2
    docs = []
    while i >= 0 and lines[i].strip().startswith("///"):
        docs.append(lines[i].strip()[3:].strip())
        i -= 1
    if not docs:
        return ""
    text = " ".join(reversed(docs))
    first = re.split(r"(?<=[.!?])\s", text)[0]
    return first[:110].rstrip()


def src_rel(file):
    return file.split("/src/", 1)[1]


def main():
    repo, out = sys.argv[1], sys.argv[2]
    items, reports = pub_items.scan_all(repo)
    used = set()
    rows = []
    for it in items:
        if it["kind"] in ("mod", "use"):
            rows.append((it, None))
            continue
        n = (it["container"] + "." if it["container"] else "") + it["name"]
        sr = src_rel(it["file"])
        hit = None
        for idx, (crate, file, name, kind, cls, role, swarm, reason) in enumerate(map_rules.R):
            if crate != it["crate"] or file != sr:
                continue
            if name is not None and not re.match(name, n):
                continue
            if kind is not None and not re.match(kind, it["kind"]):
                continue
            hit = (idx, cls, role, swarm, reason)
            break
        if hit is None:
            raise SystemExit("no rule for " + it["id"])
        used.add(hit[0])
        rows.append((it, hit))
    by_module = collections.defaultdict(list)
    by_name = collections.defaultdict(list)
    for it, hit in rows:
        if hit:
            by_module[(it["crate"], it["module"])].append(hit)
            by_name[(it["crate"], it["name"])].append(hit)
    result = []
    for it, hit in rows:
        if hit is None:
            if it["kind"] == "mod":
                path = (it["module"] + "::" if it["module"] else "") + it["name"]
                pool = [h for (c, m), hs in by_module.items() if c == it["crate"] and (m == path or m.startswith(path + "::")) for h in hs]
                what = "module " + path
            else:
                target = it["members"].split("::")[-1]
                pool = by_name.get((it["crate"], it["name"]), [])
                if not pool:
                    first = it["members"].split("::")[0]
                    pool = [h for (c, m), hs in by_module.items() if c == it["crate"] and (m == first or m.startswith(first + "::")) for h in hs]
                what = "re-export of " + it["members"]
            if not pool:
                cls, role, swarm = "adapt", "queue-journal", "no"
                reason = what + ", no items of its own"
            else:
                cls = collections.Counter(h[1] for h in pool).most_common(1)[0][0]
                role = collections.Counter(h[2] for h in pool).most_common(1)[0][0]
                swarm = "yes" if any(h[3] == "yes" for h in pool) and cls == "retire" else "no"
                reason = what + " follows the class of what it carries (" + str(len(pool)) + " items)"
        else:
            _, cls, role, swarm, reason = hit
            label = (it["container"] + "::" if it["container"] else "") + it["name"]
            reason = label + " (" + it["kind"] + "): " + reason
            d = doc_of(repo, it)
            if d:
                reason = reason + " [doc: " + d + "]"
        result.append({
            "id": it["id"], "crate": it["crate"], "module": it["module"], "container": it["container"],
            "name": it["name"], "kind": it["kind"], "file": it["file"], "line": it["line"],
            "class": cls, "role": role,
            "ry17": "RY-17" if (cls == "retire" and swarm == "yes") else "",
            "reason": reason,
        })
    unused = [i for i in range(len(map_rules.R)) if i not in used]
    with open(out, "w", newline="", encoding="utf-8") as fh:
        w = csv.DictWriter(fh, fieldnames=FIELDS, lineterminator="\n")
        w.writeheader()
        w.writerows(result)
    print("rows", len(result), "unused rules", [map_rules.R[i][1] + ":" + str(map_rules.R[i][2]) for i in unused])


if __name__ == "__main__":
    main()
