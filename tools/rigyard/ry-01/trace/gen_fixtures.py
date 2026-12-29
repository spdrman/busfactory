#!/usr/bin/env python3
import hashlib
import json
import os
import sys

FIXTURES = {"small": 3, "large": 12}


def crate_files(name, index, total):
    deps = ""
    uses = ""
    if index > 0:
        deps = '%s = { path = "../%s" }\n' % (name_of(index - 1), name_of(index - 1))
        uses = "pub fn chain(x: u64) -> u64 {\n    %s::chain(x).wrapping_mul(31).wrapping_add(%d)\n}\n" % (name_of(index - 1), index)
    else:
        uses = "pub fn chain(x: u64) -> u64 {\n    x.wrapping_add(1)\n}\n"
    modules = []
    for m in range(8):
        body = []
        for f in range(20):
            body.append(
                "pub fn f%d_%d(a: u64, b: u64) -> u64 {\n    let mut acc = a ^ %d;\n    for step in 0..%d {\n        acc = acc.wrapping_mul(6364136223846793005).wrapping_add(b ^ step);\n    }\n    acc\n}\n"
                % (m, f, (index * 1000 + m * 20 + f) * 2654435761 % (1 << 32), 16 + f)
            )
        body.append(
            "#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn deterministic() {\n        assert_eq!(f%d_0(1, 2), f%d_0(1, 2));\n        assert_ne!(f%d_0(1, 2), f%d_1(1, 2));\n    }\n}\n" % (m, m, m, m)
        )
        modules.append(("m%d.rs" % m, "\n".join(body)))
    lib = "".join("pub mod m%d;\n" % m for m in range(8)) + uses
    lib += "\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn chain_is_stable() {\n        assert_eq!(super::chain(7), super::chain(7));\n    }\n}\n"
    manifest = '[package]\nname = "%s"\nversion = "0.1.0"\nedition = "2021"\n\n[dependencies]\n%s' % (name, deps)
    files = {"Cargo.toml": manifest, "src/lib.rs": lib}
    for fname, text in modules:
        files["src/" + fname] = text
    return files


def name_of(index):
    return "fx_%02d" % index


def write_fixture(root, kind, count):
    base = os.path.join(root, kind)
    members = []
    for i in range(count):
        members.append("crates/" + name_of(i))
        for rel, text in crate_files(name_of(i), i, count).items():
            path = os.path.join(base, "crates", name_of(i), rel)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "w", encoding="utf-8", newline="\n") as fh:
                fh.write(text)
    top = '[workspace]\nresolver = "2"\nmembers = [%s]\n' % ", ".join('"%s"' % m for m in members)
    with open(os.path.join(base, "Cargo.toml"), "w", encoding="utf-8", newline="\n") as fh:
        fh.write(top)
    with open(os.path.join(base, "rust-toolchain.toml"), "w", encoding="utf-8", newline="\n") as fh:
        fh.write('[toolchain]\nchannel = "1.89.0"\n')
    return tree_digest(base)


def tree_digest(base):
    h = hashlib.sha256()
    for dp, dns, fns in os.walk(base):
        dns.sort()
        for fn in sorted(fns):
            p = os.path.join(dp, fn)
            rel = os.path.relpath(p, base).replace(os.sep, "/")
            h.update(rel.encode() + b"\0")
            with open(p, "rb") as fh:
                h.update(hashlib.sha256(fh.read()).digest())
    return h.hexdigest()


def main():
    root = sys.argv[1]
    digests = {kind: write_fixture(root, kind, count) for kind, count in FIXTURES.items()}
    json.dump(digests, sys.stdout, indent=1, sort_keys=True)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
