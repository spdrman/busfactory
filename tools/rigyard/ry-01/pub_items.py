#!/usr/bin/env python3
import csv
import json
import os
import re
import sys

CRATES = [
    ("busfactory-depot", "crates/busfactory-depot/src"),
    ("busfactory-depot-core", "crates/busfactory-depot-core/src"),
    ("busfactory-depot-runner", "crates/busfactory-depot-runner/src"),
]

FIELDS = [
    "id", "crate", "surface", "module", "container", "name", "kind",
    "file", "line", "module_chain_public", "cfg", "members",
]

USE_RE = re.compile(r"^(?:pub(?:\s*\([^)]*\))?\s+)?use\b")

ITEM_RE = re.compile(
    r'^(?P<vis>pub(?:\s*\(\s*[^)]*\))?\s+)?'
    r'(?:(?:default|async|const|unsafe|extern(?:\s+"[^"]*")?)\s+)*'
    r'(?P<kw>fn|struct|enum|union|trait|type|static|const|mod|use|impl|macro_rules!|extern\s+crate)\b'
)


def strip(src):
    out = []
    i = 0
    n = len(src)
    while i < n:
        c = src[i]
        two = src[i:i + 2]
        if two == "//":
            while i < n and src[i] != "\n":
                out.append(" ")
                i += 1
        elif two == "/*":
            depth = 1
            out.append("  ")
            i += 2
            while i < n and depth:
                if src[i:i + 2] == "/*":
                    depth += 1
                    out.append("  ")
                    i += 2
                elif src[i:i + 2] == "*/":
                    depth -= 1
                    out.append("  ")
                    i += 2
                else:
                    out.append("\n" if src[i] == "\n" else " ")
                    i += 1
        elif c == "r" and re.match(r'r#*"', src[i:i + 8]) and (i == 0 or not (src[i - 1].isalnum() or src[i - 1] == "_")):
            m = re.match(r'r(#*)"', src[i:])
            hashes = m.group(1)
            end = src.find('"' + hashes, i + len(m.group(0)))
            if end < 0:
                end = n - 1 - len(hashes)
            body = src[i:end + 1 + len(hashes)]
            out.append('""' + "".join("\n" if ch == "\n" else " " for ch in body[2:]))
            i = end + 1 + len(hashes)
        elif c == '"':
            j = i + 1
            while j < n and src[j] != '"':
                j += 2 if src[j] == "\\" else 1
            body = src[i:j + 1]
            out.append('""' + "".join("\n" if ch == "\n" else " " for ch in body[2:]))
            i = j + 1
        elif c == "'":
            if i + 1 < n and src[i + 1] == "\\":
                j = src.find("'", i + 3)
                j = n - 1 if j < 0 else j
                out.append("' '" + " " * (j - i - 2))
                i = j + 1
            elif i + 2 < n and src[i + 2] == "'":
                out.append("' '")
                i += 3
            else:
                out.append(c)
                i += 1
        else:
            out.append(c)
            i += 1
    return "".join(out)


def strip_attrs(header):
    attrs = []
    h = header.lstrip()
    while h.startswith("#"):
        j = h.find("[")
        if j < 0:
            break
        depth = 0
        k = j
        while k < len(h):
            if h[k] == "[":
                depth += 1
            elif h[k] == "]":
                depth -= 1
                if depth == 0:
                    break
            k += 1
        attrs.append(re.sub(r"\s+", " ", h[:k + 1]))
        h = h[k + 1:].lstrip()
    return attrs, h


def drop_generics(text):
    out = []
    depth = 0
    for ch in text:
        if ch == "<":
            depth += 1
        elif ch == ">":
            if depth:
                depth -= 1
        elif depth == 0:
            out.append(ch)
    return "".join(out)


def is_test_cfg(attrs):
    for a in attrs:
        if re.search(r"#\[\s*test\s*\]", a):
            return True
        if re.search(r"cfg\(\s*test\s*\)", a) or re.search(r"cfg\(\s*all\(\s*test\b", a):
            return True
    return False


def cfg_text(attrs):
    keep = [a for a in attrs if "cfg" in a and not is_test_cfg([a])]
    return " ".join(keep)


def split_use_tree(text):
    text = re.sub(r"\s+", " ", text)
    text = re.sub(r"\s*([{},:])\s*", r"\1", text).strip()
    results = []

    def walk(prefix, t):
        t = t.strip()
        if t.startswith("{") and t.endswith("}"):
            depth = 0
            start = 1
            for idx in range(1, len(t) - 1):
                ch = t[idx]
                if ch == "{":
                    depth += 1
                elif ch == "}":
                    depth -= 1
                elif ch == "," and depth == 0:
                    walk(prefix, t[start:idx])
                    start = idx + 1
            tail = t[start:len(t) - 1]
            if tail:
                walk(prefix, tail)
            return
        brace = t.find("{")
        if brace > 0 and t.endswith("}"):
            walk(prefix + t[:brace], t[brace:])
            return
        results.append(prefix + t)

    walk("", text)
    return results


class Scan:
    def __init__(self, crate, surface, root_dir):
        self.crate = crate
        self.surface = surface
        self.root_dir = root_dir
        self.items = []
        self.files = {}
        self.restricted = 0
        self.test_skipped = []

    def run(self):
        root = "lib.rs" if os.path.exists(os.path.join(self.root_dir, "lib.rs")) else "main.rs"
        self.visit_file(os.path.join(self.root_dir, root), [], True, True)
        return self

    def visit_file(self, path, modpath, chain_public, is_root_like):
        rel = path
        self.files[rel] = modpath
        with open(path, encoding="utf-8") as fh:
            src = fh.read()
        text = strip(src)
        line_starts = [0]
        for m in re.finditer("\n", text):
            line_starts.append(m.end())
        self.scan(rel, text, line_starts, modpath, chain_public, is_root_like)

    def line_of(self, line_starts, pos):
        lo, hi = 0, len(line_starts) - 1
        while lo < hi:
            mid = (lo + hi + 1) // 2
            if line_starts[mid] <= pos:
                lo = mid
            else:
                hi = mid - 1
        return lo + 1

    def add(self, rel, line, modpath, container, name, kind, chain_public, attrs, members=""):
        self.items.append({
            "crate": self.crate,
            "surface": self.surface,
            "module": "::".join(modpath),
            "container": container,
            "name": name,
            "kind": kind,
            "file": rel,
            "line": line,
            "module_chain_public": "yes" if chain_public else "no",
            "cfg": cfg_text(attrs),
            "members": members,
        })

    def scan(self, rel, text, line_starts, modpath0, chain0, is_root_like):
        base_dir = os.path.dirname(rel)
        stem = os.path.splitext(os.path.basename(rel))[0]
        child_dir = base_dir if (is_root_like or stem == "mod") else os.path.join(base_dir, stem)
        stack = [{"kind": "mod", "modpath": list(modpath0), "chain": chain0, "child_dir": child_dir, "name": ""}]
        buf_start = 0
        pd = 0
        i = 0
        n = len(text)
        buf = []
        use_open = 0

        def top():
            return stack[-1]

        while i < n:
            ch = text[i]
            ctx = top()
            kind = ctx["kind"]
            if kind == "skip":
                if ch == "{":
                    stack.append({"kind": "skip"})
                elif ch == "}":
                    stack.pop()
                i += 1
                continue
            if kind in ("enum", "struct"):
                if ch in "([":
                    pd += 1
                elif ch in ")]":
                    pd -= 1
                if ch == "{":
                    stack.append({"kind": "skip"})
                    buf.append(ch)
                    i += 1
                    continue
                if ch == "}" and pd == 0:
                    entry = "".join(buf)
                    self.count_entry(ctx, entry)
                    buf = []
                    done = stack.pop()
                    self.finish_container(done, rel, line_starts, ctx)
                    buf_start = i + 1
                    i += 1
                    continue
                if ch == "," and pd == 0:
                    self.count_entry(ctx, "".join(buf))
                    buf = []
                    i += 1
                    continue
                buf.append(ch)
                i += 1
                continue
            if ch in "([":
                pd += 1
                buf.append(ch)
                i += 1
                continue
            if ch in ")]":
                pd -= 1
                buf.append(ch)
                i += 1
                continue
            if ch == "{" and pd == 0 and USE_RE.match(strip_attrs("".join(buf))[1].strip()):
                pd += 1
                use_open += 1
                buf.append(ch)
                i += 1
                continue
            if ch == "}" and use_open:
                pd -= 1
                use_open -= 1
                buf.append(ch)
                i += 1
                continue
            if pd == 0 and ch in ";{}":
                header = "".join(buf)
                htext_pos = i - len(header)
                if ch == "}":
                    done = stack.pop()
                    if done["kind"] in ("mod", "impl", "traitimpl", "trait", "fnbody"):
                        pass
                    buf = []
                    i += 1
                    continue
                attrs, rest = strip_attrs(header)
                rest = re.sub(r"\s+", " ", rest).strip()
                lead = len(header) - len(header.lstrip())
                lineno = self.line_of(line_starts, htext_pos + lead)
                self.handle_header(stack, rel, lineno, attrs, rest, ch, line_starts, text, i)
                if ch == "{":
                    pass
                buf = []
                i += 1
                if ch == "{" and stack[-1].get("const_block"):
                    depth = 1
                    while i < n and depth:
                        if text[i] == "{":
                            depth += 1
                        elif text[i] == "}":
                            depth -= 1
                        i += 1
                    stack.pop()
                    while i < n and text[i] != ";":
                        i += 1
                    i += 1
                continue
            buf.append(ch)
            i += 1

    def count_entry(self, ctx, entry):
        entry = entry.strip()
        if not entry:
            return
        _, rest = strip_attrs(entry)
        if not rest:
            return
        if ctx["kind"] == "enum":
            ctx["members"] += 1
        else:
            if re.match(r"pub\s+(?!\()", rest):
                ctx["members"] += 1

    def finish_container(self, done, rel, line_starts, ctx):
        if ctx.get("row") is not None:
            ctx["row"]["members"] = str(ctx["members"])

    def handle_header(self, stack, rel, lineno, attrs, rest, term, line_starts, text, pos):
        ctx = stack[-1]
        kind = ctx["kind"]
        opens = term == "{"
        if not rest:
            if opens:
                stack.append({"kind": "skip"})
            return
        if kind == "trait":
            m = re.match(r"^(?:(?:async|const|unsafe|default)\s+)*(fn|type|const)\s+([A-Za-z_]\w*)", rest)
            if m and not is_test_cfg(attrs) and ctx["pub"]:
                self.add(rel, lineno, ctx["modpath"], ctx["name"], m.group(2), "trait_" + m.group(1), ctx["chain"], attrs)
            if opens:
                stack.append({"kind": "skip"})
            return
        if kind == "traitimpl":
            if opens:
                stack.append({"kind": "skip"})
            return
        mm = re.match(r"^(?:[A-Za-z_]\w*::)*task_local\s*!", rest)
        if mm and opens:
            stack.append(dict(ctx, kind="mod"))
            return
        mm = re.match(r"^id\s*!\s*\(\s*([A-Za-z_]\w*)\s*,", rest + ")")
        if mm and not opens and ctx["kind"] == "mod" and self.crate == "busfactory-depot-core":
            self.add(rel, lineno, ctx["modpath"], "", mm.group(1), "struct", ctx["chain"], attrs)
            self.add(rel, lineno, ctx["modpath"], mm.group(1), "new", "method", ctx["chain"], attrs)
            return
        m = ITEM_RE.match(rest)
        if not m:
            if opens:
                stack.append({"kind": "skip"})
            return
        kw = m.group("kw")
        vis = (m.group("vis") or "").strip()
        is_pub = vis == "pub"
        test = is_test_cfg(attrs)
        tail = rest[m.end():].strip()
        if vis.startswith("pub(") or (vis == "" and kw not in ("impl",)):
            if vis.startswith("pub("):
                self.restricted_inc(kw)
        if kw == "impl":
            head = tail
            head = re.sub(r"\bwhere\b.*$", "", head)
            flat = drop_generics(head)
            if re.search(r"\bfor\b", flat):
                if opens:
                    stack.append({"kind": "traitimpl"})
                return
            names = re.findall(r"[A-Za-z_]\w*", flat)
            tname = names[-1] if names else "?"
            if opens:
                stack.append({"kind": "skip" if test else "impl", "name": tname, "modpath": ctx["modpath"], "chain": ctx["chain"]})
            return
        if kw == "mod":
            name = re.match(r"([A-Za-z_]\w*)", tail).group(1)
            if test:
                if opens:
                    stack.append({"kind": "skip"})
                else:
                    self.test_skipped.append(os.path.join(ctx["child_dir"], name))
                return
            sub_chain = ctx["chain"] and is_pub
            if is_pub:
                self.add(rel, lineno, ctx["modpath"], "", name, "mod", ctx["chain"], attrs)
            sub = ctx["modpath"] + [name]
            if opens:
                stack.append({"kind": "mod", "modpath": sub, "chain": sub_chain, "child_dir": os.path.join(ctx["child_dir"], name), "name": name})
            else:
                p1 = os.path.join(ctx["child_dir"], name + ".rs")
                p2 = os.path.join(ctx["child_dir"], name, "mod.rs")
                p = p1 if os.path.exists(p1) else p2
                self.visit_file(p, sub, sub_chain, os.path.basename(p) == "mod.rs")
            return
        if kw in ("fn",):
            if is_pub and not test:
                name = re.match(r"([A-Za-z_]\w*)", tail).group(1)
                container = ctx["name"] if kind == "impl" else ""
                self.add(rel, lineno, ctx["modpath"], container, name, "method" if kind == "impl" else "fn", ctx["chain"], attrs)
            if opens:
                stack.append({"kind": "skip"})
            return
        if kind == "impl":
            if kw in ("const", "type") and is_pub and not test:
                name = re.match(r"([A-Za-z_]\w*)", tail).group(1)
                self.add(rel, lineno, ctx["modpath"], ctx["name"], name, "assoc_" + kw, ctx["chain"], attrs)
            if opens:
                stack.append({"kind": "skip"})
            return
        if kw in ("struct", "enum", "union"):
            name = re.match(r"([A-Za-z_]\w*)", tail).group(1)
            row = None
            if is_pub and not test:
                self.add(rel, lineno, ctx["modpath"], "", name, kw, ctx["chain"], attrs)
                row = self.items[-1]
            if opens:
                tail_flat = tail
                stack.append({"kind": "enum" if kw == "enum" else "struct", "members": 0, "row": row})
            return
        if kw == "trait":
            name = re.match(r"([A-Za-z_]\w*)", tail).group(1)
            if is_pub and not test:
                self.add(rel, lineno, ctx["modpath"], "", name, "trait", ctx["chain"], attrs)
            if opens:
                stack.append({"kind": "skip" if test else "trait", "name": name, "modpath": ctx["modpath"], "chain": ctx["chain"], "pub": is_pub})
            return
        if kw in ("const", "static", "type"):
            m2 = re.match(r"(?:mut\s+)?([A-Za-z_]\w*)", tail)
            name = m2.group(1) if m2 else "_"
            if is_pub and not test and name != "_":
                self.add(rel, lineno, ctx["modpath"], "", name, kw, ctx["chain"], attrs)
            if opens:
                stack.append({"kind": "skip", "const_block": True})
            return
        if kw == "use":
            if is_pub and not test:
                for leaf in split_use_tree(tail):
                    if leaf.endswith("::*"):
                        nm = leaf
                    elif " as " in leaf:
                        nm = leaf.split(" as ")[-1].strip()
                    else:
                        nm = leaf.split("::")[-1]
                    self.add(rel, lineno, ctx["modpath"], "", leaf if leaf.endswith("*") else nm, "use", ctx["chain"], attrs)
                    self.items[-1]["members"] = leaf
            if opens:
                stack.append({"kind": "skip"})
            return
        if kw == "macro_rules!":
            m2 = re.match(r"([A-Za-z_]\w*)", tail)
            exported = any("macro_export" in a for a in attrs)
            if exported and not test and m2:
                self.add(rel, lineno, [], "", m2.group(1), "macro", True, attrs)
            if opens:
                stack.append({"kind": "skip"})
            return
        if opens:
            stack.append({"kind": "skip"})

    def restricted_inc(self, kw):
        self.restricted += 1


def build_ids(items):
    seen = {}
    for it in items:
        parts = [it["crate"]]
        if it["module"]:
            parts.append(it["module"])
        if it["container"]:
            parts.append(it["container"])
        parts.append(it["name"])
        base = "::".join(parts) + " [" + it["kind"] + "]"
        seen[base] = seen.get(base, 0) + 1
        it["id"] = base if seen[base] == 1 else base + " #" + str(seen[base])


def scan_all(repo):
    items = []
    reports = {}
    for crate, src in CRATES:
        root = os.path.join(repo, src)
        surface = "lib" if os.path.exists(os.path.join(root, "lib.rs")) else "bin"
        cwd = os.getcwd()
        os.chdir(repo)
        try:
            sc = Scan(crate, surface, src).run()
        finally:
            os.chdir(cwd)
        all_rs = []
        for dp, _, fns in os.walk(root):
            for fn in fns:
                if fn.endswith(".rs"):
                    all_rs.append(os.path.relpath(os.path.join(dp, fn), repo))
        orphan = sorted(set(all_rs) - set(sc.files))
        reports[crate] = {
            "surface": surface,
            "rs_files": len(all_rs),
            "files_scanned": len(sc.files),
            "files_not_reached": orphan,
            "restricted_visibility_items": sc.restricted,
            "items": len(sc.items),
        }
        items.extend(sc.items)
    build_ids(items)
    return items, reports


def main():
    repo = sys.argv[1]
    out = sys.argv[2]
    items, reports = scan_all(repo)
    with open(out, "w", newline="", encoding="utf-8") as fh:
        w = csv.DictWriter(fh, fieldnames=FIELDS, lineterminator="\n")
        w.writeheader()
        for it in items:
            w.writerow(it)
    json.dump(reports, sys.stdout, indent=1)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
