import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { test } from "node:test";

const name: string = "phonedriver-sdk";
const require = createRequire(import.meta.url);

test("require() loads the CommonJS build and import loads the ESM build, with the same names", async () => {
  const required = require(name);
  const imported = await import(name);
  assert.match(require.resolve(name).replaceAll("\\", "/"), /\/dist\/cjs\/index\.js$/);
  assert.equal(typeof required.connect, "function");
  assert.equal(typeof imported.connect, "function");
  assert.deepEqual(Object.keys(required).sort(), Object.keys(imported).sort());
  assert.ok(new required.NotFound({ kind: "not_found", reason: "x" }) instanceof required.PhonedriverError);
});
