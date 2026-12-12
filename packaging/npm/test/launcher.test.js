"use strict";
const test = require("node:test");
const assert = require("node:assert");
const crypto = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawnSync } = require("node:child_process");
const { pathToFileURL } = require("node:url");

const pkg = require("../package.json");
const { targetFor, archiveName, tarProgram } = require("../lib/launcher");

const BIN = path.join(__dirname, "..", "bin", "phonedriver.js");
const posix = process.platform !== "win32";

const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "pd-npm-test-"));
test.after(() => fs.rmSync(scratch, { recursive: true, force: true }));

function tmp() {
  return fs.mkdtempSync(path.join(scratch, "test-"));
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

function run(args, release, cache, input, node = process.execPath) {
  return spawnSync(node, [BIN, ...args], {
    encoding: "utf8",
    input,
    env: {
      ...process.env,
      NODE: process.execPath,
      PHONEDRIVER_RELEASE_BASE_URL: pathToFileURL(release).href,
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

const target = targetFor(process.platform, process.arch);
const exe = posix ? "phonedriver" : "phonedriver.exe";

function cached(cache, version, extra = []) {
  const dir = path.join(cache, version, target);
  fs.mkdirSync(dir, { recursive: true });
  const binary = path.join(dir, exe);
  fs.writeFileSync(binary, "old");
  for (const name of extra) fs.writeFileSync(path.join(cache, version, name), "");
  return binary;
}

const nodeCopy = path.join(scratch, "node");
if (posix) fs.writeFileSync(nodeCopy, '#!/bin/sh\nexec "$NODE" "$@"\n', { mode: 0o755 });
else fs.copyFileSync(process.execPath, nodeCopy);

function start(cache, node = process.execPath) {
  const dir = path.join(cache, pkg.version, target);
  fs.mkdirSync(dir, { recursive: true });
  fs.linkSync(nodeCopy, path.join(dir, exe));
  const r = run(["--version"], cache, cache, undefined, node);
  assert.strictEqual(r.status, 0, r.stderr);
  assert.strictEqual(r.stdout.trim(), process.version);
  assert.strictEqual(r.stderr, "");
}

test("a start removes the cached versions older than the newest two, and never the one running", () => {
  const cache = tmp();
  for (const v of ["0.0.9", "0.1.8", "0.1.9-rc.1", "0.1.9"]) cached(cache, v);
  start(cache);
  assert.deepStrictEqual(fs.readdirSync(cache).sort(), ["0.1.9", pkg.version]);

  const ahead = tmp();
  for (const v of ["0.1.0", "98.0.0", "99.0.0"]) cached(ahead, v);
  start(ahead);
  assert.deepStrictEqual(fs.readdirSync(ahead).sort(), [pkg.version, "98.0.0", "99.0.0"]);
});

test("a start leaves what the launcher did not put in its cache, and a download in progress", () => {
  const cache = tmp();
  const outside = tmp();
  const original = cached(outside, "0.0.1");
  fs.symlinkSync(path.join(outside, "0.0.1"), path.join(cache, "0.0.1"), "junction");
  cached(cache, "0.0.2", [".dl-123-x"]);
  cached(cache, "0.0.3", ["notes.txt"]);
  fs.mkdirSync(path.join(cache, "photos"));
  cached(cache, "98.0.0");
  cached(cache, "99.0.0");
  start(cache);
  assert.deepStrictEqual(fs.readdirSync(cache).sort(), ["0.0.1", "0.0.2", "0.0.3", pkg.version, "98.0.0", "99.0.0", "photos"].sort());
  assert.strictEqual(fs.readFileSync(original, "utf8"), "old");
});

test("a target with personal files or a symlink is left intact", () => {
  const cache = tmp();
  const personal = path.join(path.dirname(cached(cache, "0.0.1")), "notes.txt");
  fs.writeFileSync(personal, "keep");
  const original = cached(tmp(), "0.0.2");
  fs.mkdirSync(path.join(cache, "0.0.2"));
  const link = path.join(cache, "0.0.2", target);
  fs.symlinkSync(path.dirname(original), link, "junction");
  const linked = cached(cache, "0.0.3");
  fs.unlinkSync(linked);
  if (posix) fs.symlinkSync(original, linked);
  else fs.symlinkSync(path.dirname(original), linked, "junction");
  cached(cache, "98.0.0");
  start(cache);
  assert.strictEqual(fs.readFileSync(personal, "utf8"), "keep");
  assert.ok(fs.lstatSync(link).isSymbolicLink());
  assert.ok(fs.lstatSync(linked).isSymbolicLink());
  assert.strictEqual(fs.readFileSync(original, "utf8"), "old");
});

test("names that only start with a version are left alone", () => {
  const cache = tmp();
  const names = ["0.0.1notes", "0.0.2.old", "00.0.3", "0.0.4-", "0.0.5-rc..1"];
  for (const name of names) cached(cache, name);
  cached(cache, "98.0.0");
  start(cache);
  assert.deepStrictEqual(fs.readdirSync(cache).sort(), [...names, pkg.version, "98.0.0"].sort());
});

test("empty versions and empty targets never displace a cached binary", () => {
  const cache = tmp();
  const previous = cached(cache, "0.1.9");
  fs.mkdirSync(path.join(cache, "98.0.0"));
  fs.mkdirSync(path.join(cache, "99.0.0", target), { recursive: true });
  start(cache);
  assert.strictEqual(fs.readFileSync(previous, "utf8"), "old");
});

test("a linked target keeps the actual running binary", () => {
  const cache = tmp();
  const actual = path.join(cache, "0.0.1", target);
  fs.mkdirSync(actual, { recursive: true });
  fs.mkdirSync(path.join(cache, pkg.version));
  fs.symlinkSync(actual, path.join(cache, pkg.version, target), "junction");
  cached(cache, "98.0.0");
  cached(cache, "99.0.0");
  start(cache);
  assert.ok(fs.existsSync(path.join(actual, exe)));
});

test("a cached version that cannot be removed is left without a word", { skip: posix && process.getuid() === 0 }, () => {
  const cache = tmp();
  cached(cache, "98.0.0");
  const stuck = cached(cache, "0.0.1");
  if (posix) fs.chmodSync(path.dirname(stuck), 0o500);
  else fs.copyFileSync(process.execPath, stuck);
  try {
    start(cache, posix ? process.execPath : stuck);
    assert.ok(fs.existsSync(stuck));
  } finally {
    if (posix) fs.chmodSync(path.dirname(stuck), 0o700);
  }
});
