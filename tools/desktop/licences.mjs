#!/usr/bin/env node
// Licence gate for the npm side of the desktop app (#317): desktop/ and shared-ui/, after `npm ci` in
// both. Rust is cargo-deny's job (desktop/src-tauri/deny.toml). Run from anywhere:
//
//   node tools/desktop/licences.mjs
//
// The checker runs through npx so it is never part of the tree it audits.
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

export const ALLOWED = ["MIT", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "0BSD", "Unicode-3.0"];

// Build and test tooling only, none of it in what ships. Named by package, so anything new still fails.
export const DEV_ONLY = {
  // jsdom's colour parser. MIT without the attribution duty, accepted for shared-ui on #305.
  "@csstools/color-helpers": "MIT-0",
  // Browser version data that @vitejs/plugin-react reaches through Babel.
  "caniuse-lite": "CC-BY-4.0",
};

/** True when an SPDX-like expression can be satisfied from the allow list. */
export function allowed(expression) {
  return String(expression)
    .replace(/[()]/g, "")
    .split(" OR ")
    .some((choice) => choice.split(" AND ").every((part) => ALLOWED.includes(part.trim())));
}

/** The "name@version: licence" lines that break the policy. `production` gets no exceptions. */
export function violations(packages, production) {
  return Object.entries(packages)
    .filter(([id, { licenses }]) => {
      if (allowed(licenses)) return false;
      const name = id.slice(0, id.lastIndexOf("@"));
      return production || DEV_ONLY[name] !== String(licenses);
    })
    .map(([id, { licenses }]) => `${id}: ${licenses}`);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const root = fileURLToPath(new URL("../..", import.meta.url));
  let failed = false;
  for (const dir of ["desktop", "shared-ui"]) {
    for (const production of [true, false]) {
      const args = ["--yes", "license-checker-rseidelsohn@4.4.2", "--start", ".", "--excludePrivatePackages", "--json"];
      if (production) args.push("--production");
      const run = spawnSync("npx", args, { cwd: root + dir, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });
      if (run.status !== 0) {
        console.error(run.stderr);
        process.exit(2);
      }
      const packages = JSON.parse(run.stdout);
      const count = Object.keys(packages).length;
      const bad = violations(packages, production);
      // An empty result means nothing was installed, which is not a pass. shared-ui ships no dependencies.
      const empty = count === 0 && !(dir === "shared-ui" && production);
      const what = `${dir}, ${production ? "shipped" : "everything installed"}`;
      console.log(`== ${what}: ${count} packages, ${bad.length || empty ? "FAILED" : "ok"}`);
      for (const line of bad) console.log("   " + line);
      failed ||= bad.length > 0 || empty;
    }
  }
  process.exit(failed ? 1 : 0);
}
