import { NotBuilt } from "./errors.js";
import { OPTION_WIRE, SPECS, Verbs, type SetFields } from "./generated.js";
import { Reply, Screenshot, readingOf } from "./results.js";
import { Transport, type TransportOptions } from "./transport.js";

export interface ConnectOptions extends TransportOptions {
  /** The device every call runs on, as `phonedriver devices` names it. Default: the only one, or PHONEDRIVER_DEVICE. */
  device?: string;
}

export interface AssertOptions {
  /** How long to retry until it holds, in milliseconds. */
  timeoutMs?: number;
}

/** A device, driven by one `phonedriver mcp` session. Its lease ends when `close()` runs or the process dies. */
export class Phone extends Verbs {
  private constructor(
    private readonly transport: Transport,
    readonly device: string | undefined,
  ) {
    super();
  }

  static async connect(options: ConnectOptions = {}): Promise<Phone> {
    return new Phone(await Transport.start(options), options.device ?? process.env.PHONEDRIVER_DEVICE);
  }

  /** Call any tool of the server by name, for what the verbs do not cover. */
  call(tool: string, args: Record<string, unknown> = {}): Promise<Reply> {
    return this.transport.call(tool, this.device && args.device === undefined ? { ...args, device: this.device } : args);
  }

  protected async run(verb: string, positional: Record<string, unknown>, options: object): Promise<unknown> {
    const spec = SPECS[verb]!;
    const args: Record<string, unknown> = { ...spec.fixed };
    const put = (into: Record<string, unknown>, key: string, value: unknown): void => {
      if (value === undefined) return;
      into[key] = key === "fields" ? normalizeFields(value as SetFields) : value;
    };
    for (const [k, v] of Object.entries(positional)) put(args, k, v);
    for (const [k, v] of Object.entries(options)) put(args, OPTION_WIRE[k] ?? k, v);
    let reply: Reply;
    if (spec.step) {
      const { timeout_ms, autonomous, expect, keep, ...step } = args;
      reply = await this.call(spec.tool, { steps: [{ tool: spec.step, ...step }], ...pick({ timeout_ms, autonomous, expect, keep }) });
    } else {
      reply = await this.call(spec.tool, args);
    }
    switch (spec.reply) {
      case "elements":
        return reply.elements;
      case "reading":
        return readingOf(reply);
      case "screenshot":
        return new Screenshot(reply.text, reply.images);
      default:
        return reply;
    }
  }

  assertText(_text: string, _options: AssertOptions = {}): Promise<void> {
    return notBuilt("assertText");
  }

  assertNoText(_text: string, _options: AssertOptions = {}): Promise<void> {
    return notBuilt("assertNoText");
  }

  assertValue(_label: string, _expected: string, _options: AssertOptions = {}): Promise<void> {
    return notBuilt("assertValue");
  }

  assertScreen(_landmark: string, _options: AssertOptions = {}): Promise<void> {
    return notBuilt("assertScreen");
  }

  assertPixels(_baseline: string, _options: AssertOptions & { region?: string; tolerance?: string; update?: boolean } = {}): Promise<void> {
    return notBuilt("assertPixels");
  }

  assertAudit(): Promise<void> {
    return notBuilt("assertAudit");
  }

  assertNetClean(): Promise<void> {
    return notBuilt("assertNetClean");
  }

  assertNetSeen(_request: string, _options: AssertOptions = {}): Promise<void> {
    return notBuilt("assertNetSeen");
  }

  /** End the session: its lease on the device goes with it. */
  async close(): Promise<void> {
    try {
      await this.release();
    } catch {
      // the process may already be gone
    }
    await this.transport.close();
  }
}

function pick(o: Record<string, unknown>): Record<string, unknown> {
  return Object.fromEntries(Object.entries(o).filter(([, v]) => v !== undefined));
}

function notBuilt(what: string): Promise<never> {
  return Promise.reject(new NotBuilt(what));
}

function normalizeFields(fields: SetFields): Array<{ field: string; value: string; secret?: boolean }> {
  return Array.isArray(fields) ? fields : Object.entries(fields).map(([field, value]) => ({ field, value }));
}

/** Start `phonedriver mcp` and return the phone it drives. */
export function connect(options: ConnectOptions = {}): Promise<Phone> {
  return Phone.connect(options);
}

/** Connect, run `fn`, and always close, so the device is released when the test ends or fails. */
export async function withPhone<T>(options: ConnectOptions, fn: (phone: Phone) => Promise<T>): Promise<T> {
  const phone = await connect(options);
  try {
    return await fn(phone);
  } finally {
    await phone.close();
  }
}
