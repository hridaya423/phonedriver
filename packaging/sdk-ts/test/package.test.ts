import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createRequire } from "node:module";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../..", import.meta.url));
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

test("a CommonJS file and an ES module of a consumer each load it with their own syntax", () => {
  const run = (kind: string, code: string) => execFileSync(process.execPath, [`--input-type=${kind}`, "-e", code], { cwd: root, encoding: "utf8" }).trim();
  assert.equal(run("commonjs", `const { connect, socketPath } = require("${name}"); console.log(typeof connect, socketPath({ PHONEDRIVER_SOCKET: "/a" }))`), "function /a");
  assert.equal(run("module", `import { connect } from "${name}"; console.log(typeof connect, import.meta.resolve("${name}").endsWith("/dist/esm/index.js"))`), "function true");
});
