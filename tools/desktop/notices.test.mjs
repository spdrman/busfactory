// node --test tools/desktop/notices.test.mjs  (#525)
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("./notices.mjs", import.meta.url));

// A stand-in cargo answers with a small virtual workspace, so resolve.root is null, and an npx that
// fails shows the command's notices never go near npm.
test("525: given a manifest dir it writes the busfactory command's crates and skips npm", { skip: process.platform === "win32" }, () => {
  const dir = mkdtempSync(join(tmpdir(), "notices-"));
  try {
    const crate = (name, source) => {
      mkdirSync(join(dir, name));
      writeFileSync(join(dir, name, "LICENSE"), `licence text of ${name}\n`);
      return { id: name, name, version: "1.0.0", license: "MIT", source, manifest_path: join(dir, name, "Cargo.toml") };
    };
    const edge = (pkg, kind) => ({ pkg, dep_kinds: [{ kind }] });
    const meta = {
      packages: [crate("busfactory", null), crate("own-lib", null), crate("linked", "registry"), crate("for-tests", "registry"), crate("not-ours", "registry")],
      workspace_members: ["busfactory", "own-lib"],
      resolve: {
        root: null,
        nodes: [
          { id: "busfactory", deps: [edge("own-lib", null), edge("for-tests", "dev")] },
          { id: "own-lib", deps: [edge("linked", null)] },
          { id: "linked", deps: [] },
          { id: "for-tests", deps: [] },
          { id: "not-ours", deps: [] },
        ],
      },
    };
    writeFileSync(join(dir, "meta.json"), JSON.stringify(meta));
    writeFileSync(join(dir, "cargo"), `#!/bin/sh\ncat '${join(dir, "meta.json")}'\n`);
    writeFileSync(join(dir, "npx"), "#!/bin/sh\nexit 1\n");
    for (const f of ["cargo", "npx"]) chmodSync(join(dir, f), 0o755);
    const run = spawnSync(process.execPath, [script, "x86_64-unknown-linux-gnu", "."], {
      encoding: "utf8",
      env: { ...process.env, PATH: `${dir}${delimiter}${process.env.PATH}` },
    });
    assert.equal(run.status, 0, run.stderr);
    assert.match(run.stdout, /licence text of linked/);
    assert.doesNotMatch(run.stdout, /for-tests|not-ours|own-lib/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
