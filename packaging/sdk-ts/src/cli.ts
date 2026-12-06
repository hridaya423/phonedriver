import { spawn, type ChildProcess } from "node:child_process";
import { PhonedriverError, ServerError } from "./errors.js";
import { ERROR_CLASSES } from "./generated.js";
import type { Env } from "./socket.js";

export interface Binary {
  command: string[];
  env: Env;
  cwd: string;
}

export interface Ran {
  code: number | null;
  stdout: string;
  stderr: string;
}

const WINDOWS = process.platform === "win32";
const GRACE_MS = 1000;
const GONE_MS = 5000;
const SIGNALS = ["SIGINT", "SIGTERM", "SIGHUP"] as const;
const live = new Set<ChildProcess>();
const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

function signalGroup(child: ChildProcess, signal: NodeJS.Signals | 0): boolean {
  try {
    process.kill(-child.pid!, signal);
    return true;
  } catch (e) {
    return (e as NodeJS.ErrnoException).code === "EPERM";
  }
}

// A command runs in a process group of its own, so that what it starts (npx's launcher, a build `dev` runs) is
// stopped with it. A terminal's Ctrl+C reaches only the foreground group, so it is passed on while one runs.
function forward(signal: NodeJS.Signals): void {
  for (const child of live) signalGroup(child, signal);
  if (process.listenerCount(signal) === 1) {
    hook("off");
    process.kill(process.pid, signal);
  }
}

const killAll = () => {
  for (const child of live) signalGroup(child, "SIGKILL");
};

function hook(how: "on" | "off"): void {
  for (const signal of SIGNALS) process[how](signal, forward);
  process[how]("exit", killAll);
}

function track(child: ChildProcess): void {
  if (WINDOWS || child.pid === undefined) return;
  if (!live.size) hook("on");
  live.add(child);
}

function untrack(child: ChildProcess): void {
  if (live.delete(child) && !live.size) hook("off");
}

async function until(ms: number, done: () => boolean): Promise<boolean> {
  const end = Date.now() + ms;
  while (!done()) {
    if (Date.now() >= end) return false;
    await sleep(20);
  }
  return true;
}

const exited = (child: ChildProcess) => child.exitCode !== null || child.signalCode !== null;

/** Stops the command and every process it started, and waits for them to end. */
async function stopTree(child: ChildProcess): Promise<void> {
  if (WINDOWS) {
    const killed = await new Promise<boolean>((resolve) => {
      const taskkill = spawn("taskkill", ["/T", "/F", "/PID", String(child.pid)], { stdio: "ignore", windowsHide: true });
      taskkill.once("error", () => resolve(false));
      taskkill.once("exit", (code) => resolve(code === 0));
    });
    if (!killed) child.kill();
  } else {
    signalGroup(child, "SIGTERM");
    if (!(await until(GRACE_MS, () => !signalGroup(child, 0)))) signalGroup(child, "SIGKILL");
    await until(GONE_MS, () => !signalGroup(child, 0));
  }
  if (!exited(child)) await Promise.race([new Promise((r) => child.once("exit", r)), sleep(GONE_MS)]);
}

/** Runs the binary; past `timeoutMs`, or once `signal` aborts, its process group is stopped before this rejects. */
export function run(bin: Binary, args: string[], timeoutMs: number, signal?: AbortSignal): Promise<Ran> {
  const [command, ...lead] = bin.command as [string, ...string[]];
  return new Promise((resolve, reject) => {
    if (signal?.aborted) return reject(signal.reason);
    const child = spawn(command, [...lead, ...args], {
      env: bin.env as NodeJS.ProcessEnv, cwd: bin.cwd, stdio: ["ignore", "pipe", "pipe"], windowsHide: true, detached: !WINDOWS,
    });
    track(child);
    const ran: Ran = { code: null, stdout: "", stderr: "" };
    child.stdout!.setEncoding("utf8").on("data", (chunk: string) => (ran.stdout += chunk));
    child.stderr!.setEncoding("utf8").on("data", (chunk: string) => (ran.stderr += chunk));
    let ended = false;
    const finish = () => {
      if (ended) return false;
      ended = true;
      clearTimeout(timer);
      signal?.removeEventListener("abort", aborted);
      return true;
    };
    const stop = (why: Error) => {
      if (!finish()) return;
      // A process the command started may hold the pipes open after it is gone.
      child.stdout!.destroy();
      child.stderr!.destroy();
      void stopTree(child).finally(() => {
        untrack(child);
        reject(why);
      });
    };
    const timer = setTimeout(() => stop(new ServerError(`${args[0]} did not end in ${timeoutMs} ms, and its process was stopped`)), timeoutMs);
    const aborted = () => stop(signal!.reason);
    signal?.addEventListener("abort", aborted, { once: true });
    child.once("error", (e: NodeJS.ErrnoException) => {
      if (!finish()) return;
      untrack(child);
      reject(new ServerError(e.code === "ENOENT" ? `${command} was not found: install phonedriver (\`npx -y phonedriver --version\` downloads it) or pass \`bin\` (or set PHONEDRIVER_BIN)` : `could not run ${command}: ${e.message}`));
    });
    child.once("close", (code) => {
      if (!finish()) return;
      untrack(child);
      resolve({ ...ran, code });
    });
  });
}

const KIND_BY_EXIT: Readonly<Record<number, string>> = { 3: "needs_user", 4: "device_gone", 5: "needs_approval", 6: "assert_failed" };

/** The error of a command that failed, from its exit code and what it printed. */
export function failure(ran: Ran): PhonedriverError {
  const said = ran.stderr.split(/\r?\n/);
  const after = (prefix: string) => said.find((l) => l.startsWith(prefix))?.slice(prefix.length) ?? null;
  const kind = KIND_BY_EXIT[ran.code ?? 0] ?? "failed";
  let data: Record<string, unknown> = {};
  if (kind === "assert_failed") {
    try {
      const all = JSON.parse(ran.stdout).assertions;
      data = { ...(all.find((a: { ok?: boolean }) => a.ok !== true) ?? all[0]) };
      if (all.length > 1) data.assertions = all;
    } catch {}
  }
  const reason = after("error: ") ?? (ran.stderr.trim() || `phonedriver ended with ${ran.code === null ? "no exit code" : `code ${ran.code}`}`);
  const Class = ERROR_CLASSES[kind] ?? PhonedriverError;
  return new Class({ kind, reason, hint: after("hint: "), data });
}
