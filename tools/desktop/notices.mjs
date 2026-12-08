#!/usr/bin/env node
// Writes the third party notices that go inside the desktop packages (#317): every Rust crate and npm
// package that ships, with its licence texts. Needs cargo and an installed desktop/node_modules.
//
//   node tools/desktop/notices.mjs <rust target triple> > desktop/THIRD-PARTY-NOTICES.txt
import { execFileSync } from "node:child_process";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../..", import.meta.url));
const run = (cmd, args, cwd) =>
  JSON.parse(execFileSync(cmd, args, { cwd: join(root, cwd), encoding: "utf8", maxBuffer: 256 * 1024 * 1024 }));
const texts = (dir) =>
  readdirSync(dir)
    .filter((f) => /^(licen[cs]e|copying|notice|unlicense|copyright)/i.test(f) && statSync(join(dir, f)).isFile())
    .sort()
    .map((f) => `--- ${f} ---\n${readFileSync(join(dir, f), "utf8").trim()}\n`);

const triple = process.argv[2];
if (!triple) throw new Error("usage: notices.mjs <rust target triple>");

const meta = run("cargo", ["metadata", "--format-version", "1", "--locked", "--filter-platform", triple], "desktop/src-tauri");
const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
const linked = new Set();
const queue = [meta.resolve.root];
while (queue.length) {
  const id = queue.pop();
  if (linked.has(id)) continue;
  linked.add(id);
  // Normal dependencies only: build and dev dependencies are not in the binary.
  for (const dep of nodes.get(id).deps) if (dep.dep_kinds.some((k) => k.kind === null)) queue.push(dep.pkg);
}
// Path crates (no source) are this repository's own, under its own licence.
const crates = meta.packages
  .filter((p) => linked.has(p.id) && p.source)
  .map((p) => ({ name: p.name, version: p.version, licence: p.license, from: `https://crates.io/crates/${p.name}/${p.version}`, dir: dirname(p.manifest_path) }));

const npm = Object.entries(
  run("npx", ["--yes", "license-checker-rseidelsohn@4.4.2", "--start", ".", "--production", "--excludePrivatePackages", "--json"], "desktop"),
).map(([id, p]) => {
  const at = id.lastIndexOf("@");
  const [name, version] = [id.slice(0, at), id.slice(at + 1)];
  return { name, version, licence: p.licenses, from: `https://www.npmjs.com/package/${name}/v/${version}`, dir: p.path };
});

if (crates.length === 0 || npm.length === 0) throw new Error("nothing found, refusing to write empty notices");

console.log("Third party software in busfactory Desktop. Each entry names its licence and where its source is published.\n");
for (const p of [...crates, ...npm].sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version))) {
  console.log(`================================================================\n${p.name} ${p.version}\nLicence: ${p.licence}\nSource: ${p.from}\n`);
  const found = texts(p.dir);
  console.log(found.length ? found.join("\n") : "(The published package carries no licence file. The licence named above applies.)\n");
}
console.error(`notices: ${crates.length} crates, ${npm.length} npm packages`);
