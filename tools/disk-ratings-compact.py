import json
import sys

FLASH = {"nvme", "sata_ssd", "sas_ssd"}


def compact(entries):
    urls = []
    seen = {}
    kept = []
    for entry in entries:
        patterns = entry.get("model_patterns") or []
        if entry["kind"] not in FLASH or not patterns or entry.get("tbw_tb") is None:
            continue
        if any(marker in pattern for pattern in patterns for marker in ("(?=", "(?!", "(?<")):
            continue
        url = entry["source_url"]
        if url not in seen:
            seen[url] = len(urls)
            urls.append(url)
        kept.append(
            {
                "p": patterns,
                "tbw": entry["tbw_tb"],
                "c": entry["confidence"][0],
                "u": seen[url],
            }
        )
    return {"units": "tbw in 10^12 bytes", "urls": urls, "e": kept}


def main():
    source, target = sys.argv[1], sys.argv[2]
    with open(source) as handle:
        entries = json.load(handle)["entries"]
    with open(target, "w") as handle:
        json.dump(compact(entries), handle, separators=(",", ":"), ensure_ascii=True)
        handle.write("\n")


main()
