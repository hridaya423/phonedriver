import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { failure, type Binary, type Ran } from "./cli.js";
import { defaultBinary } from "./launcher.js";
import { OPTION_WIRE, SPECS, Verbs } from "./generated.js";
import { orders, plan, refuse, type Args } from "./plan.js";
import { appsOf, BatchReply, devicesOf, Forked, Forks, logsOf, matching, Reading, Recording, Reply, screenshotOf, shellOf, snapshotOf, textOf } from "./results.js";
import type { Env } from "./socket.js";
import { refusal, Session } from "./transport.js";
import {
  bugCommand, bugReply, devCommand, devReply, diffBuildsCommand, diffBuildsReply, flag, matrixCommand, matrixReply, pairs,
  replayCommand, replayReply, storeShotsCommand, storeShotsReply, type Command,
} from "./workflows.js";

export interface ConnectOptions {
  /** The device every call runs on, as `phonedriver devices` names it. Default: the only one, or PHONEDRIVER_DEVICE. */
  device?: string;
  /** The phonedriver binary, which starts the daemon when none listens. Default: PHONEDRIVER_BIN, else `phonedriver` on the path, else the one `npx -y phonedriver` downloaded. */
  bin?: string | string[];
  /** Added to this process's environment, for the SDK and the binary; `undefined` removes a variable. */
  env?: Env;
  /** Where files named relative are looked for. Default: the working directory. */
  cwd?: string;
  /**
   * How long one call may take, in milliseconds, the commands the SDK runs among them. Default: 300000, and 3600000
   * for `replay`, `matrix`, `storeShots`, `diffBuilds`, `bug` and `dev`.
   */
  callTimeoutMs?: number;
}

const CALL_MS = 300_000;
const LONG_MS = 3_600_000;
const LONG = new Set(["replay", "matrix", "store_shots", "diff_builds", "bug", "dev"]);

/** The time a verb may take when the call names none: the phone's own, else the default for that verb. */
export const callTimeout = (verb: string, set?: number): number => set ?? (LONG.has(verb) ? LONG_MS : CALL_MS);

function environment(extra: Env = {}): Env {
  const env: Env = { ...process.env, ...extra };
  for (const key of Object.keys(env)) if (env[key] === undefined) delete env[key];
  return env;
}

function appScope(set: string): string {
  const apps = [...new Set(set.split(",").map((a) => a.trim()).filter(Boolean))].sort();
  return apps.length || !set.trim() ? apps.join(",") : set;
}

/** A device, driven by one session of the phonedriver daemon. Its lease ends when `close()` runs or the process dies. */
export class Phone extends Verbs {
  private lastShot: { device: string | undefined; png: Buffer } | null = null;

  private constructor(
    private readonly daemon: Session,
    private readonly binary: Binary,
    readonly device: string | undefined,
    private readonly callTimeoutMs: number | undefined,
  ) {
    super();
  }

  static async connect(options: ConnectOptions = {}): Promise<Phone> {
    const env = environment(options.env);
    const command = [options.bin ?? env.PHONEDRIVER_BIN ?? defaultBinary(env)].flat();
    const binary: Binary = { command, env, cwd: options.cwd ?? process.cwd() };
    const daemon = await Session.open({ binary, appScope: appScope(env.PHONEDRIVER_APP_SCOPE ?? ""), callTimeoutMs: options.callTimeoutMs ?? CALL_MS });
    return new Phone(daemon, binary, options.device ?? (env.PHONEDRIVER_DEVICE || undefined), options.callTimeoutMs);
  }

  /** The name the daemon knows this phone's calls by. A reconnect (after a timeout or a lost daemon) takes a new one. */
  get session(): string {
    return this.daemon.id;
  }

  /** A verb by its name with the options as the server's tools name them, or any method of the daemon (protocol.md). */
  async call(name: string, args: Record<string, unknown> = {}): Promise<Reply> {
    const spec = SPECS[name];
    if (spec && spec.tool === name) {
      const unknown = Object.keys(args).find((k) => k !== "device" && !spec.takes.includes(k));
      if (unknown) throw refuse(`\`${name}\` takes no \`${unknown}\``);
      return (await this.dispatch(name, args)) as Reply;
    }
    const device = args.device ?? this.device;
    const data = await this.send(name, device === undefined ? args : { ...args, device });
    return new Reply(textOf(name, data), data);
  }

  protected run(verb: string, positional: Record<string, unknown>, options: object): Promise<unknown> {
    const args: Args = {};
    for (const [k, v] of Object.entries(positional)) if (v !== undefined) args[k] = v;
    for (const [k, v] of Object.entries(options)) if (v !== undefined) args[OPTION_WIRE[k] ?? k] = v;
    return this.dispatch(verb, args);
  }

  private async dispatch(verb: string, given: Args): Promise<unknown> {
    const { call_timeout_ms: own, ...args } = given;
    const timeoutMs: number = own ?? callTimeout(verb, this.callTimeoutMs);
    switch (verb) {
      case "replay":
        return this.replayed(args, timeoutMs);
      case "assert_pixels":
        return this.pixels(args, timeoutMs);
      case "matrix":
        return matrixReply(await this.command(matrixCommand(args), args, timeoutMs));
      case "store_shots":
        return storeShotsReply(await this.command(storeShotsCommand(args), args, timeoutMs));
      case "diff_builds":
        return diffBuildsReply(await this.command(diffBuildsCommand(args), args, timeoutMs), this.binary.cwd);
      case "bug":
        return bugReply(await this.command(bugCommand(args), args, timeoutMs), args);
      case "dev":
        return devReply(await this.command(devCommand(args), args, timeoutMs));
    }
    if (verb === "launch" && (args.path != null || args.vars != null)) return this.alongPath(args, timeoutMs);
    if (verb === "screenshot" && args.compare) return this.compared(args, timeoutMs);
    const calls = plan(verb, args, { env: this.binary.env, cwd: this.binary.cwd, device: this.device });
    let method = "";
    let data: any;
    for (const [name, params] of calls) {
      method = name;
      data = await this.send(name, params, timeoutMs);
    }
    switch (SPECS[verb]!.reply) {
      case "snapshot":
        return method === "snapshot" ? snapshotOf(data) : snapshotOf({ ...data, text: textOf(method, data) });
      case "elements":
        return matching(snapshotOf(data).elements, args.find);
      case "reading": {
        const { label, value } = data.reading;
        return new Reading(textOf(method, data), data, label, value);
      }
      case "screenshot":
        if (!args.marks && !data.origin && data.data_b64) this.lastShot = { device: args.device ?? this.device, png: Buffer.from(data.data_b64, "base64") };
        return screenshotOf(data);
      case "devices":
        return devicesOf(data);
      case "apps":
        return appsOf(method, data);
      case "logs":
        return logsOf(data);
      case "shell":
        return shellOf(data);
      case "batch":
        return new BatchReply(textOf(method, data), data, data.steps);
      case "forked":
        return new Forked(textOf(method, data), data);
      case "forks":
        return new Forks(textOf(method, data), data);
      case "record":
        return new Recording(textOf(method, data), data);
      default:
        return new Reply(textOf(method, data), data);
    }
  }

  private async send(method: string, params: Args, timeoutMs?: number): Promise<any> {
    const data: any = await this.daemon.request(method, params, timeoutMs);
    if (data?.failed) throw refusal(data.failed.error, { step: data.failed.step }, data.observation?.text);
    if (data?.stopped) throw refusal(data.stopped.error, { set: data.stopped.set }, data.observation?.text);
    return data;
  }

  /** Runs the binary in this session, on the call's device, unless its arguments name devices of their own. */
  private command({ args, after }: Command, a: Args, timeoutMs: number, expect: unknown = undefined): Promise<Ran> {
    const named: string | undefined = a.device ?? (a.as || a.on?.length ? undefined : this.device);
    const tail = ((expect as string[] | undefined) ?? []).flatMap((o) => ["--expect", o]);
    const device = named === undefined ? [] : ["--device", named];
    return this.daemon.exclusive(timeoutMs, (session) => this.daemon.run(this.binary, [...args, ...tail, "--session", session, ...device, ...(after.length ? ["--", ...after] : [])], timeoutMs));
  }

  private async kept(args: Args, timeoutMs: number): Promise<unknown> {
    const { before, expect } = orders(args);
    for (const [method, params] of before) await this.send(method, params, Math.min(timeoutMs, callTimeout(method, this.callTimeoutMs)));
    return expect;
  }

  private async replayed(a: Args, timeoutMs: number): Promise<Reply> {
    if (a.save) {
      const other = Object.keys(a).find((k) => !["file", "save", "device"].includes(k));
      if (other) throw refuse(`\`save\` writes the session's steps to the file and takes no \`${other}\``);
    }
    const expect = a.save ? undefined : await this.kept(a, timeoutMs);
    return replayReply(await this.command(replayCommand(a), a, timeoutMs, expect));
  }

  private async alongPath(a: Args, timeoutMs: number): Promise<Reply> {
    const args = [
      "launch",
      ...flag("--path", a.path),
      ...pairs("--var", a.vars),
      ...(a.restart ? ["--restart"] : []),
      ...((a.grant as string[] | undefined) ?? []).flatMap((g) => ["--grant", g]),
      ...flag("--timeout", a.timeout_ms),
      ...(a.no_settle ? ["--no-settle"] : []),
    ];
    const ran = await this.command({ args, after: [a.app] }, a, timeoutMs, await this.kept(a, timeoutMs));
    if (ran.code !== 0) throw failure(ran);
    return new Reply(ran.stdout.trimEnd(), ran);
  }

  private async pixels(a: Args, timeoutMs: number): Promise<Reply> {
    const args = ["assert", "pixels", ...flag("--region", a.region), ...flag("--tolerance", a.tolerance), ...(a.update ? ["--update"] : []), "--json"];
    const ran = await this.command({ args, after: [a.baseline] }, a, timeoutMs);
    if (ran.code !== 0) throw failure(ran);
    const data = JSON.parse(ran.stdout);
    return new Reply(textOf("assert", data), data);
  }

  private async compared(a: Args, timeoutMs: number): Promise<unknown> {
    const { compare: _, ...plain } = a;
    if (plain.marks || plain.within || plain.unlabeled || plain.unexplained) throw refuse("`compare` takes the whole screen, so it goes with no other option");
    const before = this.lastShot?.device === (a.device ?? this.device) ? this.lastShot?.png : undefined;
    const shot = (await this.dispatch("screenshot", { ...plain, call_timeout_ms: timeoutMs })) as ReturnType<typeof screenshotOf>;
    if (!before) throw refuse("`compare` needs an earlier screenshot of this device: take one, act, then compare");
    const dir = await mkdtemp(join(tmpdir(), "phonedriver-sdk-"));
    try {
      const files = [join(dir, "before.png"), join(dir, "after.png")];
      await writeFile(files[0]!, before);
      await writeFile(files[1]!, shot.png!);
      const ran = await this.daemon.run(this.binary, ["screenshot", "--compare", ...files], timeoutMs);
      if (ran.code !== 0) throw failure(ran);
      const masked = await this.send("mask", { text: ran.stdout.trimEnd() }, timeoutMs);
      return screenshotOf({ ...(shot.data as object), data_b64: shot.png!.toString("base64") }, masked.text);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  }

  /** End the session: its lease on the device goes with it. */
  async close(): Promise<void> {
    await this.daemon.close();
  }
}

/** Connect to the daemon, starting it if none listens, and return the phone. */
export function connect(options: ConnectOptions = {}): Promise<Phone> {
  return Phone.connect(options);
}

/** Connect, run `fn`, and always close, so the device is released when the test ends or fails. */
export function withPhone<T>(fn: (phone: Phone) => Promise<T>): Promise<T>;
export function withPhone<T>(options: ConnectOptions, fn: (phone: Phone) => Promise<T>): Promise<T>;
export async function withPhone<T>(first: ConnectOptions | ((phone: Phone) => Promise<T>), second?: (phone: Phone) => Promise<T>): Promise<T> {
  const [options, fn] = typeof first === "function" ? [{}, first] : [first, second!];
  const phone = await connect(options);
  try {
    return await fn(phone);
  } finally {
    await phone.close();
  }
}
