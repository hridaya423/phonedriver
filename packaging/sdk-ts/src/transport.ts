import { spawn, type ChildProcess } from "node:child_process";
import { PhonedriverError, ServerError } from "./errors.js";
import { ERROR_CLASSES, ERROR_CODES } from "./generated.js";
import { Reply } from "./results.js";

export interface TransportOptions {
  bin?: string | string[];
  env?: Record<string, string | undefined>;
  cwd?: string;
  callTimeoutMs?: number;
}

interface Pending {
  resolve(value: unknown): void;
  reject(error: Error): void;
  timer?: NodeJS.Timeout;
}

interface Meta {
  code?: number | null;
  name?: string | null;
  message?: string;
  hint?: string | null;
  screen?: string | null;
  data?: Record<string, unknown>;
}

const STDERR_KEPT = 4000;
// A start is not a call: with a 200 ms call limit a loaded Windows host failed `initialize`.
const START_TIMEOUT_MS = 30_000;
const NAME_THE_DEVICE = new Set(["ambiguous_device", "no_device"]);
const DEVICE_HINT = "In the SDK, pass `device` to connect() or set PHONEDRIVER_DEVICE.";

/** One `phonedriver mcp` child, spoken to in MCP's JSON-RPC lines over stdio. Calls run one at a time, as the server asks. */
export class Transport {
  private readonly child: ChildProcess;
  private readonly pending = new Map<number, Pending>();
  private next = 1;
  private buffer = "";
  private stderr = "";
  private queue: Promise<unknown> = Promise.resolve();
  private closed: Error | null = null;
  private readonly callTimeoutMs: number;

  private constructor(child: ChildProcess, options: TransportOptions) {
    this.child = child;
    this.callTimeoutMs = options.callTimeoutMs ?? 300_000;
    child.stdout!.setEncoding("utf8");
    child.stdout!.on("data", (chunk: string) => this.onData(chunk));
    child.stderr!.setEncoding("utf8");
    child.stderr!.on("data", (chunk: string) => {
      this.stderr = (this.stderr + chunk).slice(-STDERR_KEPT);
    });
    child.on("error", (e: NodeJS.ErrnoException) => {
      this.fail(new ServerError(e.code === "ENOENT" ? `${child.spawnargs[0]} was not found: install phonedriver or pass \`bin\` (or set PHONEDRIVER_BIN)` : `could not start ${child.spawnargs[0]}: ${e.message}`));
    });
    child.on("close", (code, signal) => {
      const tail = this.stderr.trim();
      this.fail(new ServerError(`phonedriver mcp exited (${signal ?? `code ${code}`})${tail ? `: ${tail}` : ""}`));
    });
  }

  static async start(options: TransportOptions = {}): Promise<Transport> {
    const [bin, ...lead] = [options.bin ?? process.env.PHONEDRIVER_BIN ?? "phonedriver"].flat() as [string, ...string[]];
    const child = spawn(bin, [...lead, "mcp"], {
      stdio: ["pipe", "pipe", "pipe"],
      env: { ...process.env, ...options.env },
      cwd: options.cwd,
      windowsHide: true,
    });
    const transport = new Transport(child, options);
    try {
      await transport.request(
        "initialize",
        { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "phonedriver-sdk", version: "0.1.0" } },
        Math.max(transport.callTimeoutMs, START_TIMEOUT_MS),
      );
      transport.notify("notifications/initialized");
    } catch (e) {
      await transport.close();
      throw e;
    }
    return transport;
  }

  private fail(error: Error): void {
    if (this.closed) return;
    this.closed = error;
    for (const p of this.pending.values()) {
      if (p.timer) clearTimeout(p.timer);
      p.reject(error);
    }
    this.pending.clear();
  }

  private onData(chunk: string): void {
    this.buffer += chunk;
    for (let i = this.buffer.indexOf("\n"); i >= 0; i = this.buffer.indexOf("\n")) {
      const line = this.buffer.slice(0, i).trim();
      this.buffer = this.buffer.slice(i + 1);
      if (!line) continue;
      let message: { id?: number; result?: unknown; error?: { message?: string } };
      try {
        message = JSON.parse(line);
      } catch {
        continue;
      }
      if (typeof message.id !== "number") continue;
      const p = this.pending.get(message.id);
      if (!p) continue;
      this.pending.delete(message.id);
      if (p.timer) clearTimeout(p.timer);
      if (message.error) p.reject(new ServerError(`the server answered with a protocol error: ${message.error.message ?? "unknown"}`));
      else p.resolve(message.result);
    }
  }

  private send(message: object): void {
    if (this.closed) throw this.closed;
    this.child.stdin!.write(JSON.stringify(message) + "\n");
  }

  private notify(method: string): void {
    this.send({ jsonrpc: "2.0", method });
  }

  private request(method: string, params: object, timeoutMs = this.callTimeoutMs): Promise<unknown> {
    return new Promise((resolve, reject) => {
      if (this.closed) return reject(this.closed);
      const id = this.next++;
      const pending: Pending = { resolve, reject };
      pending.timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new ServerError(`${method} got no answer in ${timeoutMs} ms`));
      }, timeoutMs);
      this.pending.set(id, pending);
      try {
        this.send({ jsonrpc: "2.0", id, method, params });
      } catch (e) {
        this.pending.delete(id);
        clearTimeout(pending.timer);
        reject(e as Error);
      }
    });
  }

  /** Call a tool. A refusal is thrown as its typed error; anything else is a Reply. */
  call(tool: string, args: Record<string, unknown>): Promise<Reply> {
    const run = this.queue.then(async () => toReply(await this.request("tools/call", { name: tool, arguments: args })));
    this.queue = run.catch(() => undefined);
    return run;
  }

  async close(): Promise<void> {
    if (this.closed) return;
    const done = new Promise<void>((resolve) => this.child.once("close", () => resolve()));
    this.child.stdin!.end();
    const kill = setTimeout(() => this.child.kill(), 5000);
    await done;
    clearTimeout(kill);
  }
}

interface ToolResult {
  content?: Array<{ type: string; text?: string; data?: string; mimeType?: string }>;
  isError?: boolean;
  _meta?: { phonedriver?: Meta };
}

export function toReply(result: unknown): Reply {
  const r = result as ToolResult;
  const text = (r.content ?? []).filter((c) => c.type === "text").map((c) => c.text ?? "").join("\n");
  const images = (r.content ?? []).filter((c) => c.type === "image").map((c) => ({ data: c.data ?? "", mimeType: c.mimeType ?? "image/png" }));
  const meta = r._meta?.phonedriver;
  if (meta) throw refusal(meta, text);
  if (r.isError) throw new PhonedriverError({ kind: "failed", reason: text, text });
  return new Reply(text, images);
}

export function refusal(meta: Meta, text: string): PhonedriverError {
  const kind = meta.name ?? (meta.code != null ? ERROR_CODES[meta.code] : undefined) ?? "failed";
  const Class = ERROR_CLASSES[kind] ?? PhonedriverError;
  const sdk = NAME_THE_DEVICE.has(kind) ? `\n${DEVICE_HINT}` : "";
  const hint = meta.hint ? `${meta.hint}${sdk}` : sdk ? DEVICE_HINT : meta.hint;
  return new Class({ code: meta.code, kind, reason: meta.message ?? text, hint, screen: meta.screen, data: meta.data, text: sdk ? `${text}${sdk}` : text });
}
