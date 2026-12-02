import { execFileSync, spawnSync } from "node:child_process";
import { readFileSync, mkdirSync, writeFileSync } from "node:fs";
import { randomBytes } from "node:crypto";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "..", "..", "..");
const arg = (name, fallback) => {
  const i = process.argv.indexOf(`--${name}`);
  return i >= 0 ? process.argv[i + 1] : fallback;
};
const platform = arg("platform");
const lang = arg("lang");
const device = arg("device");
const bin = arg("bin");
const runs = Number(arg("runs", "10"));
const APP = "dev.phonedriver.testbed";
const pythonPath = process.env.SDK_PYTHONPATH ?? "";

const command =
  lang === "ts"
    ? [process.execPath, ["--test", join(root, "packaging", "sdk-ts", "dist-test", "examples", "login.test.js")]]
    : [process.env.SDK_PYTHON ?? "python3", ["-m", "pytest", "-q", "-p", "no:cacheprovider", join(root, "packaging", "sdk-py", "examples")]];

const adb = (...a) => execFileSync(process.env.ADB ?? "adb", ["-s", device.replace(/^android:/, ""), ...a], { encoding: "utf8" });
const udid = () => device.replace(/^sim:/, "");
const iosLog = () => join(execFileSync("xcrun", ["simctl", "get_app_container", udid(), APP, "data"], { encoding: "utf8" }).trim(), "Documents", "putb.log");

function clearLog() {
  if (platform === "android") adb("logcat", "-c");
  else writeFileSync(iosLog(), "");
}

function readLog() {
  if (platform === "android") return adb("logcat", "-d", "-s", "PUTB:I");
  return readFileSync(iosLog(), "utf8");
}

const events = (text) =>
  text.split("\n").map((l) => l.slice(l.indexOf("{"))).filter((l) => l.startsWith("{")).flatMap((l) => {
    try { return [JSON.parse(l)]; } catch { return []; }
  });

let passed = 0;
const rows = [];
for (let i = 1; i <= runs; i++) {
  const secret = `pd-${randomBytes(6).toString("hex")}`;
  clearLog();
  const started = Date.now();
  const r = spawnSync(command[0], command[1], {
    encoding: "utf8",
    env: { ...process.env, PHONEDRIVER_BIN: bin, PHONEDRIVER_DEVICE: device, PD_TEST_SECRET: secret, PYTHONPATH: pythonPath },
    cwd: lang === "py" ? join(root, "packaging", "sdk-py") : join(root, "packaging", "sdk-ts"),
  });
  const log = events(readLog());
  const email = log.filter((e) => e.ev === "text" && String(e.field).toLowerCase() === "plain").at(-1);
  const pw = log.filter((e) => e.ev === "text" && String(e.field).toLowerCase() === "password").at(-1);
  const leaked = [r.stdout, r.stderr, readLog()].some((s) => (s ?? "").includes(secret));
  const ok = r.status === 0 && email?.value === "ada@example.com" && (pw?.len ?? pw?.length) === secret.length && !leaked;
  if (ok) passed++;
  rows.push({ run: i, test: r.status === 0, email: email?.value ?? null, password_length: pw?.len ?? pw?.length ?? null, leaked, ms: Date.now() - started });
  if (!ok) console.log(`run ${i} failed (status ${r.status}, ${r.error ?? "no spawn error"}):\n${(r.stdout ?? "").slice(-1500)}\n${(r.stderr ?? "").slice(-800)}`);
}
console.log(JSON.stringify(rows));
console.log(`${lang} on ${platform}: ${passed} of ${runs}`);
process.exit(passed === runs ? 0 : 1);
