import { spawn } from "node:child_process";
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

export function run(bin: Binary, args: string[], timeoutMs: number): Promise<Ran> {
  const [command, ...lead] = bin.command as [string, ...string[]];
  return new Promise((resolve, reject) => {
    const child = spawn(command, [...lead, ...args], { env: bin.env as NodeJS.ProcessEnv, cwd: bin.cwd, stdio: ["ignore", "pipe", "pipe"], windowsHide: true });
    const ran: Ran = { code: null, stdout: "", stderr: "" };
    child.stdout!.setEncoding("utf8").on("data", (chunk: string) => (ran.stdout += chunk));
    child.stderr!.setEncoding("utf8").on("data", (chunk: string) => (ran.stderr += chunk));
    const timer = setTimeout(() => child.kill(), timeoutMs);
    child.once("error", (e: NodeJS.ErrnoException) => {
      clearTimeout(timer);
      reject(new ServerError(e.code === "ENOENT" ? `${command} was not found: install phonedriver or pass \`bin\` (or set PHONEDRIVER_BIN)` : `could not run ${command}: ${e.message}`));
    });
    child.once("close", (code) => {
      clearTimeout(timer);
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
      data = JSON.parse(ran.stdout).assertions[0];
    } catch {}
  }
  const reason = after("error: ") ?? (ran.stderr.trim() || `phonedriver ended with ${ran.code === null ? "no exit code" : `code ${ran.code}`}`);
  const Class = ERROR_CLASSES[kind] ?? PhonedriverError;
  return new Class({ kind, reason, hint: after("hint: "), data });
}
