#!/usr/bin/env python3
import collections
import csv
import json
import os
import re
import sys

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import pub_items

CLASSES = {"reuse", "adapt", "retire"}
MACRO_GENERATED = {"crates/busfactory-depot-core/src/id.rs": 2}
LINE_RE = re.compile(r'^\s*pub\s+(?:(?:async|const|unsafe|extern(?:\s+"[^"]*")?)\s+)*(fn|struct|enum|union|trait|type|const|static|mod)\b')
SECONDARY = ("method", "fn", "struct", "enum", "union", "trait", "type", "const", "static", "mod", "assoc_const", "assoc_type")


def compare(source_ids, map_rows):
    map_ids = [r["id"] for r in map_rows]
    seen = collections.Counter(map_ids)
    return {
        "missing": sorted(set(source_ids) - set(map_ids)),
        "stale": sorted(set(map_ids) - set(source_ids)),
        "duplicates": sorted(i for i, c in seen.items() if c > 1),
    }


def row_problems(map_rows):
    bad = []
    for r in map_rows:
        if r["class"] not in CLASSES:
            bad.append(r["id"] + ": class " + repr(r["class"]))
        if not r["reason"].strip():
            bad.append(r["id"] + ": empty reason")
        if r["ry17"] not in ("", "RY-17") or (r["ry17"] and r["class"] != "retire"):
            bad.append(r["id"] + ": bad ry17 flag")
    return bad


def line_crosscheck(repo, items):
    expected = collections.Counter(
        it["file"] for it in items if it["kind"] in SECONDARY and it["kind"] != "trait_fn"
    )
    diffs = []
    for it_file in sorted({it["file"] for it in items} | set(MACRO_GENERATED)):
        with open(os.path.join(repo, it_file), encoding="utf-8") as fh:
            lines = fh.read().split("\n")
        count = 0
        in_test = False
        for line in lines:
            if re.match(r"^#\[cfg\(test\)\]", line):
                in_test = True
            if LINE_RE.match(line) and not in_test:
                count += 1
        got = expected.get(it_file, 0) - MACRO_GENERATED.get(it_file, 0)
        if count != got:
            diffs.append({"file": it_file, "line_regex": count, "extractor": got})
    return diffs


def main():
    repo, map_path = sys.argv[1], sys.argv[2]
    self_test = "--self-test" in sys.argv
    items, reports = pub_items.scan_all(repo)
    with open(map_path, newline="", encoding="utf-8") as fh:
        map_rows = list(csv.DictReader(fh))
    source_ids = [it["id"] for it in items]
    result = compare(source_ids, map_rows)
    problems = row_problems(map_rows)
    crosscheck = line_crosscheck(repo, items)
    unreached = [f for c in reports.values() for f in c["files_not_reached"]]
    summary = {
        "source_items": len(source_ids),
        "map_rows": len(map_rows),
        "missing": len(result["missing"]),
        "stale": len(result["stale"]),
        "duplicates": len(result["duplicates"]),
        "row_problems": len(problems),
        "line_crosscheck_mismatches": len(crosscheck),
        "rs_files_not_reached": len(unreached),
        "per_crate": {c: {"items": r["items"], "rs_files": r["rs_files"], "surface": r["surface"]} for c, r in reports.items()},
        "by_class": dict(collections.Counter(r["class"] for r in map_rows)),
    }
    ok = not (result["missing"] or result["stale"] or result["duplicates"] or problems or crosscheck or unreached)
    if self_test:
        synthetic = [{"id": i} for i in source_ids]
        dropped = compare(source_ids, synthetic[1:])
        extra = compare(source_ids, synthetic + [{"id": "busfactory-depot::not_there [fn]"}])
        twice = compare(source_ids, synthetic + [synthetic[0]])
        negative = {
            "dropping_one_row_reports_one_missing": len(dropped["missing"]) == 1,
            "adding_a_row_reports_one_stale": len(extra["stale"]) == 1,
            "repeating_a_row_reports_one_duplicate": len(twice["duplicates"]) == 1,
        }
        summary["negative_controls"] = negative
        ok = ok and all(negative.values())
    print(json.dumps(summary, indent=1))
    for key in ("missing", "stale", "duplicates"):
        for i in result[key][:20]:
            print(key, i)
    for p in problems[:20]:
        print("problem", p)
    for d in crosscheck[:20]:
        print("crosscheck", d)
    print("RESULT", "OK" if ok else "FAIL")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
