"use strict";
const crypto = require("node:crypto");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawn, spawnSync } = require("node:child_process");

const pkg = require("../package.json");

const TARGETS = {
  "darwin-arm64": "aarch64-apple-darwin",
  "darwin-x64": "x86_64-apple-darwin",
  "linux-arm64": "aarch64-unknown-linux-gnu",
  "linux-x64": "x86_64-unknown-linux-gnu",
  "win32-x64": "x86_64-pc-windows-msvc",
};

const DEFAULT_BASE = `https://github.com/hridaya423/phonedriver/releases/download/v${pkg.version}`;

function targetFor(platform, arch) {
  const target = TARGETS[`${platform}-${arch}`];
  if (!target) {
    throw new Error(
      `no prebuilt binary for ${platform} ${arch}. Supported: ${Object.keys(TARGETS).join(", ")}. ` +
        "Build from source: https://github.com/hridaya423/phonedriver/blob/main/docs/reference.md#install",
    );
  }
  return target;
}

function cacheRoot(env, platform) {
  if (env.PHONEDRIVER_NPM_CACHE) return env.PHONEDRIVER_NPM_CACHE;
  if (platform === "win32") {
    return path.join(env.LOCALAPPDATA || path.join(os.homedir(), "AppData", "Local"), "phonedriver", "npm");
  }
  if (platform === "darwin") return path.join(os.homedir(), "Library", "Caches", "phonedriver", "npm");
  return path.join(env.XDG_CACHE_HOME || path.join(os.homedir(), ".cache"), "phonedriver", "npm");
}

function archiveName(target) {
  return `phonedriver-${target}.${target.includes("windows") ? "zip" : "tar.gz"}`;
}

// Git Bash puts GNU tar first on PATH; it reads "C:\\..." as a remote host and cannot open a zip. Windows ships bsdtar in System32.
function tarProgram(platform, env) {
  if (platform !== "win32") return "tar";
  return path.win32.join(env.SystemRoot || "C:\\Windows", "System32", "tar.exe");
}

// Node's fetch reports every network error as "fetch failed"; what went wrong is in its cause.
function failure(err) {
  const cause = err.cause;
  if (!cause) return err.message;
  return `${err.message} (${[cause.code, cause.message].filter(Boolean).join(": ")})`;
}

// Node's fetch ignores HTTPS_PROXY unless NODE_USE_ENV_PROXY=1 (Node 22.21, 24 and later).
function proxyNote(env) {
  const proxy = env.HTTPS_PROXY || env.https_proxy || env.HTTP_PROXY || env.http_proxy;
  if (!proxy || env.NODE_USE_ENV_PROXY === "1") return "";
  return " A proxy is set, and Node's fetch uses it only with NODE_USE_ENV_PROXY=1 (Node 22.21, 24 and later).";
}

async function fetchBytes(url) {
  if (url.startsWith("file:")) return fs.readFileSync(new URL(url));
  const res = await fetch(url, { redirect: "follow" });
  if (!res.ok) throw new Error(`GET ${url} answered ${res.status}`);
  return Buffer.from(await res.arrayBuffer());
}

function findBinary(dir, exe) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      const found = findBinary(full, exe);
      if (found) return found;
    } else if (entry.name === exe) {
      return full;
    }
  }
  return null;
}

async function ensureBinary({ env = process.env, platform = process.platform, arch = process.arch, log } = {}) {
  const target = targetFor(platform, arch);
  const exe = platform === "win32" ? "phonedriver.exe" : "phonedriver";
  const dir = path.join(cacheRoot(env, platform), pkg.version, target);
  const cached = path.join(dir, exe);
  if (fs.existsSync(cached)) return cached;

  const base = (env.PHONEDRIVER_RELEASE_BASE_URL || DEFAULT_BASE).replace(/\/+$/, "");
  const name = archiveName(target);
  log(`phonedriver ${pkg.version}: first run, downloading ${name} from ${base} (cached for next time)`);

  let archive;
  let sumText;
  try {
    [archive, sumText] = await Promise.all([fetchBytes(`${base}/${name}`), fetchBytes(`${base}/${name}.sha256`)]);
  } catch (err) {
    throw new Error(
      `download failed: ${failure(err)}.${proxyNote(env)} Check your connection, or install another way: ` +
        "https://github.com/hridaya423/phonedriver/blob/main/docs/reference.md#install",
    );
  }

  const expected = sumText.toString("utf8").trim().split(/\s+/)[0].toLowerCase();
  const actual = crypto.createHash("sha256").update(archive).digest("hex");
  if (expected !== actual) {
    throw new Error(`checksum mismatch for ${name}: expected ${expected}, got ${actual}. Nothing was installed.`);
  }

  fs.mkdirSync(path.dirname(dir), { recursive: true });
  const work = fs.mkdtempSync(path.join(path.dirname(dir), `.dl-${process.pid}-`));
  try {
    const archivePath = path.join(work, name);
    fs.writeFileSync(archivePath, archive);
    const out = path.join(work, "out");
    fs.mkdirSync(out);
    const tar = spawnSync(tarProgram(platform, env), ["-xf", archivePath, "-C", out], { encoding: "utf8" });
    if (tar.error || tar.status !== 0) {
      throw new Error(`could not unpack ${name} with tar: ${tar.error ? tar.error.message : tar.stderr.trim()}`);
    }
    const found = findBinary(out, exe);
    if (!found) throw new Error(`${name} does not contain ${exe}`);
    fs.chmodSync(found, 0o755);
    fs.mkdirSync(dir, { recursive: true });
    fs.renameSync(found, cached);
  } finally {
    fs.rmSync(work, { recursive: true, force: true });
  }
  return cached;
}

// A release ranks above its own prereleases, as the SDKs' launchers rank them.
function rank(name) {
  const found = /^(\d+)\.(\d+)\.(\d+)(-)?/.exec(name);
  return found && [Number(found[1]), Number(found[2]), Number(found[3]), found[4] ? 0 : 1];
}

// Each release leaves about 40 MB. A version folder holding anything but target folders (a download in progress,
// a file of someone else's in PHONEDRIVER_NPM_CACHE) is left alone, and so is one Windows will not delete.
function prune(root, running) {
  const targets = Object.values(TARGETS);
  try {
    fs.readdirSync(root, { withFileTypes: true })
      .filter((entry) => entry.isDirectory() && rank(entry.name))
      .filter((entry) => fs.readdirSync(path.join(root, entry.name)).every((name) => targets.includes(name)))
      .map((entry) => [rank(entry.name), entry.name])
      .sort(([a], [b]) => b[0] - a[0] || b[1] - a[1] || b[2] - a[2] || b[3] - a[3])
      .slice(2)
      .filter(([, name]) => name !== running)
      .forEach(([, name]) => {
        try {
          fs.rmSync(path.join(root, name), { recursive: true, force: true });
        } catch {}
      });
  } catch {}
}

async function main(argv, opts = {}) {
  const env = opts.env || process.env;
  const log = opts.log || ((line) => process.stderr.write(`${line}\n`));
  const binary = await ensureBinary({ env, platform: opts.platform, arch: opts.arch, log });
  return new Promise((resolve, reject) => {
    const child = spawn(binary, argv, { stdio: "inherit", env: { ...env, PHONEDRIVER_NPX: "1" } });
    const forward = (sig) => () => child.kill(sig);
    const handlers = ["SIGINT", "SIGTERM", "SIGHUP"].map((sig) => [sig, forward(sig)]);
    for (const [sig, fn] of handlers) process.on(sig, fn);
    child.on("spawn", () => prune(cacheRoot(env, opts.platform || process.platform), pkg.version));
    child.on("error", reject);
    child.on("exit", (code, signal) => {
      for (const [sig, fn] of handlers) process.off(sig, fn);
      resolve(code === null ? 128 + (os.constants.signals[signal] || 0) : code);
    });
  });
}

module.exports = { targetFor, cacheRoot, archiveName, tarProgram, ensureBinary, main, TARGETS };
