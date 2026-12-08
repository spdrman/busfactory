// node --test tools/desktop/licences.test.mjs  (#317)
import assert from "node:assert/strict";
import { test } from "node:test";
import { allowed, violations } from "./licences.mjs";

test("317: copyleft and unknown licences are refused", () => {
  for (const bad of ["GPL-3.0", "AGPL-3.0-only", "LGPL-2.1", "UNLICENSED", "MIT*", "MIT AND GPL-2.0", "Custom: x"]) {
    assert.equal(allowed(bad), false, bad);
  }
  for (const good of ["MIT", "Apache-2.0 OR MIT", "(MIT OR GPL-3.0)", "MIT AND ISC"]) {
    assert.equal(allowed(good), true, good);
  }
});

test("317: a dev-only exception never covers what ships, another package or another licence", () => {
  const tree = { "caniuse-lite@1.0.0": { licenses: "CC-BY-4.0" } };
  assert.deepEqual(violations(tree, false), []);
  assert.equal(violations(tree, true).length, 1);
  assert.equal(violations({ "other@1.0.0": { licenses: "CC-BY-4.0" } }, false).length, 1);
  assert.equal(violations({ "caniuse-lite@1.0.0": { licenses: "GPL-3.0" } }, false).length, 1);
});
