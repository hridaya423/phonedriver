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
const { targetFor, archiveName } = require("../lib/launcher");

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

test("a bad checksum installs nothing and says so", { skip: !posix }, () => {
  const { release } = fakeRelease("#!/bin/sh\necho hi\n", { badSum: true });
  const cache = tmp();
  const r = run(["--version"], release, cache);
  assert.strictEqual(r.status, 1);
  assert.match(r.stderr, /checksum mismatch/);
  assert.strictEqual(r.stdout, "");
  assert.ok(!fs.existsSync(path.join(cache, pkg.version)));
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
