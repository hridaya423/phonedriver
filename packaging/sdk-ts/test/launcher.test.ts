import assert from "node:assert/strict";
import { chmodSync, mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { cachedBinary, defaultBinary } from "../src/launcher.js";

const TARGET = "aarch64-apple-darwin";

function cache(root: string, versions: string[], target = TARGET, exe = "phonedriver"): void {
  for (const version of versions) {
    const dir = join(root, version, target);
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, exe), "#!/bin/sh\n");
    chmodSync(join(dir, exe), 0o755);
  }
}

function scratch() {
  const dir = mkdtempSync(join(tmpdir(), "pdlauncher-"));
  mkdirSync(join(dir, "empty"));
  return { dir, env: { PATH: join(dir, "empty"), PHONEDRIVER_NPM_CACHE: join(dir, "cache") } };
}

test("the newest cached binary is found when none is on the path", () => {
  const { dir, env } = scratch();
  cache(env.PHONEDRIVER_NPM_CACHE, ["0.2.0", "0.10.1", "0.9.0"]);
  assert.equal(cachedBinary(env, "darwin", "arm64"), join(dir, "cache", "0.10.1", TARGET, "phonedriver"));
});

test("a release is taken over its own prerelease", () => {
  const { dir, env } = scratch();
  cache(env.PHONEDRIVER_NPM_CACHE, ["0.2.1", "0.2.1-rc.1", "0.2.0"]);
  assert.equal(cachedBinary(env, "darwin", "arm64"), join(dir, "cache", "0.2.1", TARGET, "phonedriver"));
});

test("a folder named phonedriver on the path is not a binary", () => {
  const { dir, env } = scratch();
  cache(env.PHONEDRIVER_NPM_CACHE, ["0.2.0"]);
  mkdirSync(join(dir, "empty", "phonedriver"));
  assert.equal(defaultBinary(env, "darwin", "arm64"), join(dir, "cache", "0.2.0", TARGET, "phonedriver"));
});

test("a download in progress or another system's binary is not taken", () => {
  const { env } = scratch();
  cache(env.PHONEDRIVER_NPM_CACHE, [".dl-123-abc", "0.2.0"], "x86_64-unknown-linux-gnu");
  assert.equal(cachedBinary(env, "darwin", "arm64"), undefined);
});

test("windows looks for the exe under LOCALAPPDATA", () => {
  const dir = mkdtempSync(join(tmpdir(), "pdlauncher-"));
  const root = join(dir, "local", "phonedriver", "npm");
  cache(root, ["0.2.0"], "x86_64-pc-windows-msvc", "phonedriver.exe");
  assert.equal(
    cachedBinary({ LOCALAPPDATA: join(dir, "local") }, "win32", "x64"),
    join(root, "0.2.0", "x86_64-pc-windows-msvc", "phonedriver.exe"),
  );
});

test("a binary on the path wins over the cache, and the cache over nothing", () => {
  const { dir, env } = scratch();
  cache(env.PHONEDRIVER_NPM_CACHE, ["0.2.0"]);
  const key = { platform: "darwin", arch: "arm64" } as const;
  assert.equal(defaultBinary(env, key.platform, key.arch), join(dir, "cache", "0.2.0", TARGET, "phonedriver"));
  mkdirSync(join(dir, "bin"));
  writeFileSync(join(dir, "bin", "phonedriver"), "#!/bin/sh\n");
  chmodSync(join(dir, "bin", "phonedriver"), 0o755);
  assert.equal(defaultBinary({ ...env, PATH: join(dir, "bin") }, key.platform, key.arch), "phonedriver");
  assert.equal(defaultBinary({ PATH: join(dir, "empty"), PHONEDRIVER_NPM_CACHE: join(dir, "none") }, key.platform, key.arch), "phonedriver");
});
