"use strict";
const test = require("node:test");
const assert = require("node:assert");
const crypto = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawnSync } = require("node:child_process");

const pkg = require("../package.json");
const { targetFor, archiveName, tarProgram } = require("../lib/launcher");

const BIN = path.join(__dirname, "..", "bin", "phonedriver.js");
const posix = process.platform !== "win32";

function tmp() {
  return fs.mkdtempSync(path.join(os.tmpdir(), "pd-npm-test-"));
}

function fakeRelease(script, { badSum = false } = {}) {
  const root = tmp();
  const target = targetFor(process.platform, process.arch);
  const stage = path.join(root, "stage", `phonedriver-${target}`);
  fs.mkdirSync(stage, { recursive: true });
  fs.writeFileSync(path.join(stage, "phonedriver"), script, { mode: 0o755 });
  const release = path.join(root, "release");
  fs.mkdirSync(release);
  const name = archiveName(target);
  const tar = spawnSync("tar", ["-cJf", path.join(release, name), "-C", path.join(root, "stage"), `phonedriver-${target}`]);
  assert.strictEqual(tar.status, 0, String(tar.stderr));
  const hash = crypto.createHash("sha256").update(fs.readFileSync(path.join(release, name))).digest("hex");
  fs.writeFileSync(path.join(release, `${name}.sha256`), `${badSum ? "0".repeat(64) : hash}  ${name}\n`);
  return { release, root };
}

function run(args, release, cache, input) {
  return spawnSync(process.execPath, [BIN, ...args], {
    encoding: "utf8",
    input,
    env: {
      ...process.env,
      PHONEDRIVER_RELEASE_BASE_URL: `file://${release}`,
      PHONEDRIVER_NPM_CACHE: cache,
    },
  });
}

test("target map covers the five cargo-dist targets", () => {
  assert.strictEqual(targetFor("darwin", "arm64"), "aarch64-apple-darwin");
  assert.strictEqual(targetFor("darwin", "x64"), "x86_64-apple-darwin");
  assert.strictEqual(targetFor("linux", "x64"), "x86_64-unknown-linux-gnu");
  assert.strictEqual(targetFor("linux", "arm64"), "aarch64-unknown-linux-gnu");
  assert.strictEqual(targetFor("win32", "x64"), "x86_64-pc-windows-msvc");
  assert.strictEqual(archiveName("x86_64-pc-windows-msvc"), "phonedriver-x86_64-pc-windows-msvc.zip");
  assert.throws(() => targetFor("freebsd", "x64"), /no prebuilt binary for freebsd x64/);
});

test("package, Cargo and server.json versions agree", () => {
  const root = path.join(__dirname, "..", "..", "..");
  const cargo = fs.readFileSync(path.join(root, "Cargo.toml"), "utf8").match(/^version = "([^"]+)"/m)[1];
  const server = JSON.parse(fs.readFileSync(path.join(root, "server.json"), "utf8"));
  assert.strictEqual(pkg.version, cargo);
  assert.strictEqual(server.version, cargo);
  assert.strictEqual(server.packages[0].version, cargo);
  assert.strictEqual(server.packages[0].identifier, pkg.name);
  assert.strictEqual(server.name, pkg.mcpName);
});

test("first run downloads, verifies, caches and passes args, stdin and exit code through", { skip: !posix }, () => {
  const { release } = fakeRelease('#!/bin/sh\necho "args:$*"\nread line\necho "stdin:$line"\nexit 7\n');
  const cache = tmp();
  const first = run(["mcp", "--x"], release, cache, "hello\n");
  assert.strictEqual(first.status, 7);
  assert.strictEqual(first.stdout, "args:mcp --x\nstdin:hello\n");
  assert.match(first.stderr, /first run, downloading phonedriver-.* from file:/);
  assert.ok(fs.existsSync(path.join(cache, pkg.version, targetFor(process.platform, process.arch), "phonedriver")));

  fs.rmSync(release, { recursive: true });
  const second = run(["--version"], release, cache);
  assert.strictEqual(second.status, 7);
  assert.strictEqual(second.stdout, "args:--version\nstdin:\n");
  assert.strictEqual(second.stderr, "");
});

test("the binary is told that npx started it, so init registers npx and not the cached file", { skip: !posix }, () => {
  const { release } = fakeRelease('#!/bin/sh\necho "npx:$PHONEDRIVER_NPX"\n');
  const told = run(["init"], release, tmp());
  assert.strictEqual(told.stdout, "npx:1\n");
});

test("a bad checksum installs nothing and says so", { skip: !posix }, () => {
  const { release } = fakeRelease("#!/bin/sh\necho hi\n", { badSum: true });
  const cache = tmp();
  const r = run(["--version"], release, cache);
  assert.strictEqual(r.status, 1);
  assert.match(r.stderr, /checksum mismatch/);
  assert.strictEqual(r.stdout, "");
  assert.ok(!fs.existsSync(path.join(cache, pkg.version)));
});

test("a missing release explains the failure and points at the other installers", () => {
  const empty = tmp();
  const r = run(["--version"], empty, tmp());
  assert.strictEqual(r.status, 1);
  assert.match(r.stderr, /download failed/);
  assert.match(r.stderr, /#install/);
});

test("a refused connection names its cause, and a set proxy says how Node uses it", async () => {
  const net = require("node:net");
  const port = await new Promise((resolve) => {
    const server = net.createServer().listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
  const r = spawnSync(process.execPath, [BIN, "--version"], {
    encoding: "utf8",
    env: {
      ...process.env,
      PHONEDRIVER_RELEASE_BASE_URL: `http://127.0.0.1:${port}`,
      PHONEDRIVER_NPM_CACHE: tmp(),
      HTTPS_PROXY: "http://proxy.example:3128",
      NODE_USE_ENV_PROXY: "",
    },
  });
  assert.strictEqual(r.status, 1);
  assert.match(r.stderr, /ECONNREFUSED/);
  assert.match(r.stderr, /NODE_USE_ENV_PROXY=1/);
});

test("on Windows the archive is unpacked by the system tar, not the first tar on PATH", () => {
  assert.strictEqual(tarProgram("win32", { SystemRoot: "D:\\Windows" }), "D:\\Windows\\System32\\tar.exe");
  assert.strictEqual(tarProgram("win32", {}), "C:\\Windows\\System32\\tar.exe");
  assert.strictEqual(tarProgram("linux", {}), "tar");
  assert.strictEqual(tarProgram("darwin", {}), "tar");
});

function cached(cache, version, extra = []) {
  const dir = path.join(cache, version, targetFor(process.platform, process.arch));
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, "phonedriver"), "old");
  for (const name of extra) fs.writeFileSync(path.join(cache, version, name), "");
}

test("a start removes the cached versions older than the newest two, and never the one running", { skip: !posix }, () => {
  const { release } = fakeRelease("#!/bin/sh\necho hi\n");
  const cache = tmp();
  for (const v of ["0.0.9", "0.1.8", "0.1.9-rc.1", "0.1.9"]) cached(cache, v);
  assert.strictEqual(run(["--version"], release, cache).status, 0);
  assert.deepStrictEqual(fs.readdirSync(cache).sort(), ["0.1.9", pkg.version]);

  const ahead = tmp();
  for (const v of ["0.1.0", "98.0.0", "99.0.0"]) cached(ahead, v);
  assert.strictEqual(run(["--version"], release, ahead).status, 0);
  assert.deepStrictEqual(fs.readdirSync(ahead).sort(), [pkg.version, "98.0.0", "99.0.0"]);
});

test("a start leaves what the launcher did not put in its cache, and a download in progress", { skip: !posix }, () => {
  const { release } = fakeRelease("#!/bin/sh\necho hi\n");
  const cache = tmp();
  const outside = tmp();
  cached(outside, "0.0.1");
  fs.symlinkSync(path.join(outside, "0.0.1"), path.join(cache, "0.0.1"));
  cached(cache, "0.0.2", [".dl-123-x"]);
  cached(cache, "0.0.3", ["notes.txt"]);
  fs.mkdirSync(path.join(cache, "photos"));
  cached(cache, "98.0.0");
  cached(cache, "99.0.0");
  assert.strictEqual(run(["--version"], release, cache).status, 0);
  assert.deepStrictEqual(fs.readdirSync(cache).sort(), ["0.0.1", "0.0.2", "0.0.3", pkg.version, "98.0.0", "99.0.0", "photos"].sort());
  assert.strictEqual(fs.readdirSync(path.join(outside, "0.0.1")).length, 1);
});

test("a cached version that cannot be removed is left without a word", { skip: !posix || process.getuid() === 0 }, () => {
  const { release } = fakeRelease("#!/bin/sh\necho hi\n");
  const cache = tmp();
  for (const v of ["0.0.1", "98.0.0", "99.0.0"]) cached(cache, v);
  run(["--version"], release, cache);
  cached(cache, "0.0.1");
  const stuck = path.join(cache, "0.0.1", targetFor(process.platform, process.arch));
  fs.chmodSync(stuck, 0o500);
  try {
    const r = run(["--version"], release, cache);
    assert.strictEqual(r.status, 0);
    assert.strictEqual(r.stderr, "");
    assert.strictEqual(r.stdout, "hi\n");
    assert.ok(fs.existsSync(path.join(stuck, "phonedriver")));
  } finally {
    fs.chmodSync(stuck, 0o700);
  }
});
