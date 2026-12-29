#!/usr/bin/env python3
import collections
import csv
import re
import sys

PIN = "a773aaf17ece85e9f49323e526e1b73f50576d1f"


def base_reason(reason):
    reason = re.sub(r" \[doc: .*\]$", "", reason)
    return re.sub(r"^.*? \([a-z_]+\): ", "", reason, count=1)


def main():
    src, out = sys.argv[1], sys.argv[2]
    with open(src, newline="", encoding="utf-8") as fh:
        rows = list(csv.DictReader(fh))
    lines = ["# Depot public item map, reuse adapt or retire", ""]
    lines.append("Source: crates busfactory-depot, busfactory-depot-core and busfactory-depot-runner at main " + PIN + ". " + str(len(rows)) + " items. The classes are PROPOSED (my reading of the inspected source), the list of items is checked against the source by tools/rigyard/ry-01/check_map.py.")
    lines.append("")
    lines.append("## Counts")
    lines.append("")
    classes = ["reuse", "adapt", "retire"]
    lines.append("| Crate | reuse | adapt | retire | of which flagged RY-17 |")
    lines.append("|---|---|---|---|---|")
    for crate in sorted({r["crate"] for r in rows}):
        sub = [r for r in rows if r["crate"] == crate]
        c = collections.Counter(r["class"] for r in sub)
        lines.append("| " + crate + " | " + " | ".join(str(c[k]) for k in classes) + " | " + str(sum(1 for r in sub if r["ry17"])) + " |")
    lines.append("")
    lines.append("| Role | reuse | adapt | retire | of which flagged RY-17 |")
    lines.append("|---|---|---|---|---|")
    roles = sorted({r["role"] for r in rows})
    for role in roles:
        sub = [r for r in rows if r["role"] == role]
        c = collections.Counter(r["class"] for r in sub)
        lines.append("| " + role + " | " + " | ".join(str(c[k]) for k in classes) + " | " + str(sum(1 for r in sub if r["ry17"])) + " |")
    lines.append("")
    for role in roles:
        lines.append("## " + role)
        lines.append("")
        groups = collections.OrderedDict()
        for r in rows:
            if r["role"] != role:
                continue
            key = (r["crate"], r["file"].split("/src/", 1)[1], r["class"], base_reason(r["reason"]), r["ry17"])
            groups.setdefault(key, []).append(r)
        for (crate, file, cls, reason, ry17), rs in sorted(groups.items()):
            names = ", ".join(sorted({(x["container"] + "::" if x["container"] else "") + x["name"] for x in rs}))
            flag = " (RY-17)" if ry17 else ""
            lines.append("- **" + cls + flag + "** " + crate + " " + file + ": " + reason + ". Items (" + str(len(rs)) + "): " + names)
        lines.append("")
    with open(out, "w", encoding="utf-8") as fh:
        fh.write("\n".join(lines) + "\n")


if __name__ == "__main__":
    main()
