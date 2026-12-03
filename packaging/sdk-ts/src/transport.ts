import { randomBytes } from "node:crypto";
import type { Socket } from "node:net";
import { run, type Binary } from "./cli.js";
import { PhonedriverError, ServerError } from "./errors.js";
import { ERROR_CLASSES, ERROR_CODES } from "./generated.js";
import { dial, socketPath } from "./socket.js";

export const VERSION = "0.2.0";

const START_TIMEOUT_MS = 30_000;
const READY_WAIT_MS = 3000;
const RELEASE_TIMEOUT_MS = 5000;
const VERSION_MISMATCH = -32010;
const OLDEST = [0, 2, 0];
const NAME_THE_DEVICE = new Set(["ambiguous_device", "no_device"]);
const DEVICE_HINT = "In the SDK, pass `device` to connect() or set PHONEDRIVER_DEVICE.";

export interface RpcError {
  code?: number;
  message?: string;
  data?: Record<string, unknown> | null;
}

/** The typed error for what the daemon refused with. */
export function refusal(error: RpcError, extra: Record<string, unknown> = {}, screenNow?: string): PhonedriverError {
  const { code_name, hint, screen, ...data } = error.data ?? {};
  const kind = (code_name as string | undefined) ?? ERROR_CODES[error.code ?? 0] ?? "failed";
  const Class = ERROR_CLASSES[kind] ?? PhonedriverError;
  const sdk = NAME_THE_DEVICE.has(kind) ? DEVICE_HINT : "";
  return new Class({
    code: error.code,
    kind,
    reason: error.message ?? kind,
    hint: [hint as string | undefined, sdk].filter(Boolean).join("\n") || null,
    screen: screenNow || (screen as string | undefined) || null,
    data: { ...data, ...extra },
  });
}

class Refused extends Error {
  constructor(readonly error: RpcError) {
    super(error.message);
  }
}

interface Pending {
  resolve(value: unknown): void;
  reject(error: Error): void;
  timer: NodeJS.Timeout;
}

class Connection {
  private readonly pending = new Map<number, Pending>();
  private readonly overdue = new Set<number>();
  private next = 1;
  private parts: string[] = [];
  private gone: Error | null = null;

  constructor(private readonly socket: Socket) {
    if (socket.destroyed) this.gone = new ServerError("lost the daemon");
    socket.setEncoding("utf8");
    socket.on("data", (chunk: string) => this.read(chunk));
    socket.on("error", (e) => this.fail(new ServerError(`lost the daemon: ${e.message}`)));
    socket.on("close", () => this.fail(new ServerError("the daemon closed the connection")));
  }

  /** A call is still running at the daemon, which runs the calls of a connection one at a time. */
  get busy(): boolean {
    return this.pending.size > 0 || this.overdue.size > 0;
  }

  private read(chunk: string): void {
    let start = 0;
    for (let end = chunk.indexOf("\n"); end >= 0; end = chunk.indexOf("\n", start)) {
      this.parts.push(chunk.slice(start, end));
      this.line(this.parts.join(""));
      this.parts = [];
      start = end + 1;
    }
    this.parts.push(chunk.slice(start));
  }

  private line(line: string): void {
    let message: { id?: number; result?: unknown; error?: RpcError };
    try {
      message = JSON.parse(line);
    } catch {
      this.fail(new ServerError("the daemon sent a line that is not JSON"));
      this.socket.destroy();
      return;
    }
    if (typeof message.id !== "number") return;
    this.overdue.delete(message.id);
    const p = this.pending.get(message.id);
    if (!p) return;
    this.pending.delete(message.id);
    clearTimeout(p.timer);
    if (message.error) p.reject(new Refused(message.error));
    else p.resolve(message.result);
  }

  private fail(error: Error): void {
    this.gone ??= error;
    for (const p of this.pending.values()) {
      clearTimeout(p.timer);
      p.reject(this.gone);
    }
    this.pending.clear();
  }

  request(method: string, params: object, timeoutMs: number): Promise<unknown> {
    return new Promise((resolve, reject) => {
      if (this.gone) return reject(this.gone);
      const id = this.next++;
      const timer = setTimeout(() => {
        this.pending.delete(id);
        this.overdue.add(id);
        reject(new ServerError(`${method} got no answer in ${timeoutMs} ms`));
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
      this.socket.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    });
  }

  hangUp(why: string): Promise<void> {
    this.fail(new ServerError(why));
    if (this.socket.closed) return Promise.resolve();
    return new Promise((resolve) => {
      this.socket.once("close", () => resolve());
      this.socket.destroy();
    });
  }
}

export interface SessionOptions {
  binary: Binary;
  appScope: string;
  callTimeoutMs: number;
}

async function listening(path: string): Promise<Socket | null> {
  try {
    return await dial(path);
  } catch (e) {
    if (e instanceof PhonedriverError) throw e;
    return null;
  }
}

async function installedVersion(binary: Binary): Promise<string | null> {
  return /phonedriver (\S+)/.exec((await run(binary, ["--version"], START_TIMEOUT_MS)).stdout)?.[1] ?? null;
}

function speaks(version: string): boolean {
  const parts = /^(\d+)\.(\d+)\.(\d+)/.exec(version)?.slice(1).map(Number);
  if (!parts) return false;
  const differs = OLDEST.findIndex((n, i) => parts[i] !== n);
  return differs < 0 || parts[differs]! > OLDEST[differs]!;
}

function tooOld(installed: string | null, refused: RpcError = {}): PhonedriverError {
  const oldest = OLDEST.join(".");
  const is = installed === null ? "of no version it names" : installed;
  return refusal({
    code: VERSION_MISMATCH,
    message: `the installed phonedriver is ${is}, and this SDK needs ${oldest} or newer`,
    data: { ...refused.data, code_name: "version_mismatch", hint: `Upgrade phonedriver to ${oldest} or newer, or pass \`bin\` (or set PHONEDRIVER_BIN) to one that is.` },
  });
}

async function startDaemon(options: SessionOptions, session: string): Promise<void> {
  const env = { ...options.binary.env, PHONEDRIVER_DEVICE: undefined };
  const ran = await run({ ...options.binary, env }, ["expect", "--session", session], START_TIMEOUT_MS);
  if (ran.code === 0) return;
  // phonedriver 0.1 has no `expect`, so an old binary fails here before it can be greeted.
  const installed = await installedVersion(options.binary);
  if (installed !== null && !speaks(installed)) throw tooOld(installed);
  throw new ServerError(`the daemon could not be started: ${ran.stderr.trim() || `code ${ran.code}`}`);
}

async function gone(path: string): Promise<void> {
  const deadline = Date.now() + READY_WAIT_MS;
  for (let socket = await listening(path); socket; socket = await listening(path)) {
    socket.destroy();
    if (Date.now() >= deadline) throw new ServerError(`the daemon of another version did not stop in ${READY_WAIT_MS / 1000} s: run \`phonedriver daemon stop\`, then connect again`);
    await new Promise((r) => setTimeout(r, 20));
  }
}

async function join(path: string, options: SessionOptions, session: string): Promise<Connection> {
  let socket = await listening(path);
  if (!socket) {
    await startDaemon(options, session);
    const deadline = Date.now() + READY_WAIT_MS;
    while (!(socket = await listening(path))) {
      if (Date.now() >= deadline) throw new ServerError(`the daemon was started and nothing listens at ${path}`);
      await new Promise((r) => setTimeout(r, 20));
    }
  }
  return new Connection(socket);
}

/** One session of the daemon over its socket. Calls run one at a time, as the phone is one shared screen. */
export class Session {
  private queue: Promise<unknown> = Promise.resolve();
  private closing: Promise<void> | null = null;

  private constructor(
    readonly id: string,
    private readonly connection: Connection,
    private readonly callTimeoutMs: number,
  ) {}

  static async open(options: SessionOptions): Promise<Session> {
    const id = `sdk-${process.pid}-${randomBytes(4).toString("hex")}`;
    const path = socketPath(options.binary.env);
    const timeout = Math.max(options.callTimeoutMs, START_TIMEOUT_MS);
    let connection = await join(path, options, id);
    const hello = (version: string) => connection.request("hello", { version, client: "sdk", progress: false, session: id, app_scope: options.appScope }, timeout);
    try {
      try {
        await hello(VERSION);
      } catch (e) {
        if (!(e instanceof Refused) || e.error.code !== VERSION_MISMATCH) throw e;
        const installed = await installedVersion(options.binary);
        if (installed === null || !speaks(installed)) throw tooOld(installed, e.error);
        try {
          await hello(installed);
        } catch (again) {
          if (!(again instanceof Refused) || again.error.code !== VERSION_MISMATCH || Number(again.error.data?.others ?? 0) > 0) throw again;
          await connection.request("shutdown", { session: id }, READY_WAIT_MS).catch(() => undefined);
          await connection.hangUp("restarting the daemon");
          await gone(path);
          connection = await join(path, options, id);
          await hello(installed);
        }
      }
    } catch (e) {
      await connection.hangUp("the session did not open");
      throw e instanceof Refused ? refusal(e.error) : e;
    }
    return new Session(id, connection, options.callTimeoutMs);
  }

  request(method: string, params: Record<string, unknown>): Promise<unknown> {
    if (this.closing) return Promise.reject(new ServerError("this phone is closed"));
    const sent = this.queue.then(() => this.send(method, params, this.callTimeoutMs));
    this.queue = sent.catch(() => undefined);
    return sent;
  }

  private async send(method: string, params: Record<string, unknown>, timeoutMs: number): Promise<unknown> {
    try {
      return await this.connection.request(method, { ...params, session: this.id }, timeoutMs);
    } catch (e) {
      throw e instanceof Refused ? refusal(e.error) : e;
    }
  }

  /** Releases the session's leases and hangs up. With a call still running, hanging up alone ends the session. */
  close(): Promise<void> {
    this.closing ??= (async () => {
      if (!this.connection.busy) await this.send("release", {}, Math.min(this.callTimeoutMs, RELEASE_TIMEOUT_MS)).catch(() => undefined);
      await this.connection.hangUp("this phone is closed");
    })();
    return this.closing;
  }
}
