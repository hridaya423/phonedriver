import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { connect as dial } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, beforeEach, describe, test, type TestContext } from "node:test";
import { fileURLToPath } from "node:url";
import {
  AssertFailed, ERROR_CLASSES, InvalidParams, NeedsApproval, NeedsUser, NotFound, NotAsExpected, NotSettled, PhonedriverError,
  Screenshot, ServerError, VersionMismatch, connect, withPhone, socketPath, SPECS, OPTION_WIRE, type Phone, type Step,
} from "../src/index.js";
import { dial as dialSocket } from "../src/socket.js";
import { callTimeout } from "../src/phone.js";
import { VERSION } from "../src/transport.js";
import { Forked, Forks, Recording, ReplayReply } from "../src/results.js";
import { replayReply, storeShotsReply } from "../src/workflows.js";

const fake = fileURLToPath(new URL("../../../sdk/fake-phonedriver.mjs", import.meta.url));
const shared = (name: string) => JSON.parse(readFileSync(fileURLToPath(new URL(`../../../sdk/${name}`, import.meta.url)), "utf8"));
const errors: Array<{ code: number | null; name: string }> = shared("errors.json").errors;
const wire: { device: string; cases: Array<{ verb: string; args: unknown[]; options: Record<string, unknown>; sends: Array<[string, Record<string, unknown>]> }> } = shared("wire.json");
const commands: { device: string; cases: Array<{ verb: string; args: unknown[]; options: Record<string, unknown>; argv: string[] }> } = shared("cli.json");
const vectors: { cases: Array<{ platform: NodeJS.Platform | "unix"; name: string; env: Record<string, string>; path: string }> } = shared("test/socket-vectors.json");
const bin = [process.execPath, fake];
const CLEAN = { PHONEDRIVER_DEVICE: undefined, PHONEDRIVER_GUARD: undefined, PHONEDRIVER_ASK: undefined, PHONEDRIVER_FILES: undefined, PHONEDRIVER_APP_SCOPE: undefined, PHONEDRIVER_BIN: undefined };
for (const key of Object.keys(CLEAN)) delete process.env[key];

interface Fake {
  dir: string;
  env: Record<string, string | undefined>;
  lines(): Array<Record<string, any>>;
  sent(): Array<[string, Record<string, any>]>;
  argv(): string[][];
  stop(): void;
}

const readLines = (path: string) => (existsSync(path) ? readFileSync(path, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l)) : []);

function place(extra: Record<string, string> = {}): Fake {
  const dir = mkdtempSync(join(tmpdir(), "pdsdk-"));
  const socket = process.platform === "win32" ? `\\\\.\\pipe\\${dir.split(/[\\/]/).at(-1)}` : join(dir, "d.sock");
  const env = { ...CLEAN, PHONEDRIVER_SOCKET: socket, FAKE_LOG: join(dir, "log"), FAKE_ARGV: join(dir, "argv"), FAKE_PID: join(dir, "pid"), ...extra };
  const lines = () => readLines(env.FAKE_LOG);
  return {
    dir,
    env,
    lines,
    sent: () => lines().filter((m) => m.method && !["hello", "shutdown"].includes(m.method)).map((m) => {
      const { session: _, ...params } = m.params;
      return [m.method, params];
    }),
    argv: () => readLines(env.FAKE_ARGV),
    stop() {
      if (existsSync(env.FAKE_PID)) {
        try {
          process.kill(Number(readFileSync(env.FAKE_PID, "utf8")));
        } catch {}
      }
      rmSync(dir, { recursive: true, force: true });
    },
  };
}

async function serving(at: Fake): Promise<ChildProcess> {
  const child = spawn(process.execPath, [fake, "serve"], { stdio: "ignore", env: { ...process.env, ...at.env } as NodeJS.ProcessEnv });
  for (let i = 0; i < 500; i++) {
    const up = await new Promise<boolean>((resolve) => {
      const socket = dial(at.env.PHONEDRIVER_SOCKET!, () => (socket.destroy(), resolve(true)));
      socket.on("error", () => resolve(false));
    });
    if (up) break;
    await new Promise((r) => setTimeout(r, 10));
  }
  return child;
}

async function daemon(extra: Record<string, string> = {}): Promise<Fake> {
  const at = place(extra);
  const child = await serving(at);
  const stop = at.stop;
  at.stop = () => {
    child.kill();
    stop();
  };
  return at;
}

async function phoneOn(t: TestContext, extra: Record<string, string> = {}, options: Record<string, unknown> = {}): Promise<{ phone: Phone; at: Fake }> {
  const at = await daemon(extra);
  const phone = await connect({ bin, device: "fake:1", env: at.env, ...options });
  t.after(async () => {
    await phone.close();
    at.stop();
  });
  return { phone, at };
}

const camel = (s: string) => s.replace(/_([a-z])/g, (_, c: string) => c.toUpperCase());

describe("what each verb sends the daemon", () => {
  let at: Fake;
  let phone: Phone;
  before(async () => {
    at = await daemon();
    phone = await connect({ bin, device: wire.device, env: at.env });
  });
  after(async () => {
    await phone.close();
    at.stop();
  });

  wire.cases.forEach((c, i) => {
    test(`${i} ${c.verb} ${JSON.stringify(c.options)}`, async () => {
      const mark = at.sent().length;
      await invoke(phone, c.verb, c.args.map((a) => (a === null ? undefined : a)), c.options);
      const sent = at.sent().slice(mark).map(([m, p]) => [m, p.folder === process.cwd() ? { ...p, folder: "$CWD" } : p]);
      assert.deepEqual(sent, c.sends);
    });
  });

  test("every verb of the table has a case, but the ones the CLI does", () => {
    const covered = new Set(wire.cases.map((c) => c.verb));
    const uncovered = Object.keys(SPECS).filter((v) => !covered.has(v)).sort();
    assert.deepEqual(uncovered, ["assert_pixels", "bug", "dev", "diff_builds", "matrix", "replay", "store_shots"]);
    assert.deepEqual([...new Set(commands.cases.map((c) => c.verb))].filter((v) => v !== "launch").sort(), uncovered);
    assert.equal(OPTION_WIRE.noSettle, "no_settle");
  });
});

const padded = (args: unknown[], count: number) => [...args, ...Array(Math.max(0, count - args.length)).fill(undefined)];

function invoke(phone: Phone, verb: string, args: unknown[], options: Record<string, unknown>): Promise<unknown> {
  const method = (phone as unknown as Record<string, (...a: unknown[]) => Promise<unknown>>)[camel(verb)]!;
  const spec = SPECS[verb]!;
  const named = Object.fromEntries(Object.entries(options).map(([k, v]) => [camel(k), v]));
  return method.apply(phone, spec.options ? [...padded(args, spec.positional), named] : args);
}

describe("what each CLI-backed verb runs", () => {
  let at: Fake;
  let phone: Phone;
  before(async () => {
    at = await daemon();
    phone = await connect({ bin, device: commands.device, env: at.env, cwd: at.dir });
  });
  after(async () => {
    await phone.close();
    at.stop();
  });

  commands.cases.forEach((c, i) => {
    test(`${i} ${c.verb} ${JSON.stringify(c.options)}`, async () => {
      const mark = at.argv().length;
      await invoke(phone, c.verb, c.args, c.options);
      assert.deepEqual(at.argv().slice(mark).map((a) => a.map((v) => (v === phone.session ? "$SESSION" : v))), [c.argv]);
    });
  });
});

describe("replies are the daemon's fields", () => {
  test("a snapshot has its elements whole, and its text", async (t) => {
    const { phone } = await phoneOn(t);
    const shot = await phone.snapshot();
    assert.match(shot.text, /@e1 button "Sign in"/);
    assert.deepEqual(shot.elements[1], {
      ref: "@e2", role: "textbox", label: "Email", value: "ada@example.com", hint: null, id: "dev.app:id/email_box",
      bounds: { x: 0, y: 200, w: 360, h: 60 }, state: ["enabled", "focused"], actions: ["tap", "edit"], source: "tree",
    });
    assert.equal(shot.elements[2]!.source, "ocr");
  });

  for (const [query, refs] of [["sign", ["@e1"]], ["EMAIL_BOX", ["@e2"]], ["night", ["@e3"]], ["ada@", ["@e2"]], ["sign|dark", ["@e1", "@e3"]], ["switch", ["@e3"]], ["nothing", []]] as const) {
    test(`find ${query} is what the daemon's find keeps`, async (t) => {
      const { phone } = await phoneOn(t);
      assert.deepEqual((await phone.find(query)).map((e) => e.ref), refs);
    });
  }

  test("check gives the reading's fields, and raises NotAsExpected when equals differs", async (t) => {
    const { phone } = await phoneOn(t);
    const reading = await phone.check("Total", { equals: "€24.99" });
    assert.deepEqual([reading.label, reading.value, reading.shown], ["Total", "€24.99", true]);
    assert.equal((await phone.check("Heading")).value, null);
    await assert.rejects(phone.check("Total", { equals: "€1.00" }), (e: unknown) => e instanceof NotAsExpected && e.code === -32027 && e.data.expected === "€1.00");
  });

  test("devices, apps, logs and shell are objects", async (t) => {
    const { phone } = await phoneOn(t);
    const devices = await phone.devices();
    assert.deepEqual([devices.devices[0]!.id, devices.devices[0]!.leasedBy, devices.devices[0]!.leaseIdleS], ["android:emulator-5554", "other", 4]);
    assert.match(devices.text, /^android:emulator-5554 {2}Pixel {2}Android 17/);
    assert.deepEqual((await phone.apps()).apps, [{ name: "Testbed", id: "dev.phonedriver.testbed" }]);
    const logs = await phone.logs();
    assert.deepEqual([logs.app, logs.output, logs.omitted, logs.crash], ["dev.phonedriver.testbed", "line one\nline two", 3, "java.lang.Boom"]);
    const ran = await phone.shell("false");
    assert.deepEqual([ran.exit, ran.stdout, ran.stderr, ran.timedOut, ran.ms], [2, "out", "bad", false, 7]);
    assert.match(ran.text, /exit 2/);
  });

  test("an action's text is its summary and the screen, and its data is the daemon's", async (t) => {
    const { phone } = await phoneOn(t);
    const reply = await phone.tap("Sign in");
    assert.match(reply.text, /^ok tap .* · verified\n@e1 button "Sign in"$/);
    assert.equal((reply.data as { verified: boolean }).verified, true);
    assert.ok(reply.includes("Sign in"));
  });

  test("the daemon's own objects are there for what has no class of its own", async (t) => {
    const { phone } = await phoneOn(t);
    assert.deepEqual((await phone.perf()).data, { measured: 4, unmeasured: 0, notable: [] });
    assert.match((await phone.snapshot({ page: true })).text, /Hello/);
    assert.match((await phone.snapshot({ notifications: true })).text, /Mail: hello/);
    assert.deepEqual([(await phone.resume()).text, (await phone.resume()).data], ["ok", {}]);
  });

  test("a screenshot has the PNG, the size, and saves without blocking", async (t) => {
    const { phone, at } = await phoneOn(t);
    const shot = await phone.screenshot({ marks: true });
    assert.ok(shot instanceof Screenshot);
    assert.deepEqual([shot.png?.toString(), shot.width, shot.height, shot.text], ["not really a png", 360, 800, "360x800 at scale 1"]);
    const saved = shot.save(join(at.dir, "a.png"));
    assert.ok(saved instanceof Promise);
    await saved;
    assert.equal(readFileSync(join(at.dir, "a.png"), "utf8"), "not really a png");
  });

  test("a batch that stops raises the failed step's own error, with its number", async (t) => {
    const { phone } = await phoneOn(t);
    assert.equal((await phone.batch([{ tool: "press", key: "back" }])).steps.length, 1);
    await assert.rejects(phone.batch([{ tool: "press", key: "back" }, { tool: "tap", target: "Missing" }]), (e: unknown) => e instanceof NotFound && e.data.step === 2 && e.screen === "screen after");
  });

  test("a set that stopped raises the field's error", async (t) => {
    const { phone } = await phoneOn(t);
    await assert.rejects(phone.set({ Stuck: "x" }), (e: unknown) => e instanceof NotSettled && "set" in e.data);
  });

  test("what a step may not carry is refused before anything is sent", async (t) => {
    const { phone, at } = await phoneOn(t);
    for (const step of [{ tool: "tap", target: "a", device: "x" }, { tool: "tap", target: "a", autonomous: true }, { tool: "fly" }, { target: "a" }]) {
      await assert.rejects(phone.batch([step as Step]), PhonedriverError);
    }
    await assert.rejects(phone.set({ "1,2": "x" }), PhonedriverError);
    await assert.rejects(phone.swipe(undefined, { to: "@e1" }), PhonedriverError);
    assert.deepEqual(at.sent(), []);
  });
});

describe("refusals", () => {
  let at: Fake;
  let phone: Phone;
  before(async () => {
    at = await daemon();
    phone = await connect({ bin, env: at.env });
  });
  after(async () => {
    await phone.close();
    at.stop();
  });

  for (const e of errors.filter((e) => e.code !== null)) {
    test(`${e.name} is its own class, with code, hint and screen`, async () => {
      await assert.rejects(phone.tap(`refuse:${e.name}`), (err: unknown) => {
        assert.ok(err instanceof PhonedriverError);
        assert.ok(err instanceof ERROR_CLASSES[e.name]!);
        assert.deepEqual([err.kind, err.code, err.reason], [e.name, e.code, `${e.name} message`]);
        assert.ok(err.hint?.startsWith(`${e.name} hint`));
        assert.equal(err.hint?.includes("pass `device` to connect()"), e.name === "ambiguous_device" || e.name === "no_device");
        assert.equal(err.screen, `screen of ${e.name}`);
        assert.match(err.message, new RegExp(`hint: ${e.name} hint`));
        return true;
      });
    });
  }

  test("an assert that does not hold rejects with AssertFailed and what it saw", async () => {
    await assert.rejects(phone.assertText("Receipt"), (e: unknown) => {
      assert.ok(e instanceof AssertFailed);
      const { kind, expected, actual, waited_ms } = e.data;
      assert.deepEqual({ kind, expected, actual, waited_ms }, { kind: "text", expected: '"Receipt" on the screen', actual: '"Cart"', waited_ms: 5000 });
      return true;
    });
  });
});

describe("secrets", () => {
  test("a typed secret is in no reply and no error", async (t) => {
    const { phone } = await phoneOn(t);
    const secret = "hunter2-hunter2";
    const seen: string[] = [];
    seen.push(JSON.stringify(await phone.type(secret, { into: "Password", secret: true })));
    seen.push(JSON.stringify(await phone.set([{ field: "Password", value: secret, secret: true }])));
    seen.push(JSON.stringify(await phone.shell(`echo ${secret}`, { secret: true })));
    await phone.type(secret, { into: "refuse:secret_field", secret: true }).catch((e: Error) => seen.push(String(e.stack), JSON.stringify(e)));
    await phone.batch([{ tool: "type", text: secret, secret: true, device: "x" }]).catch((e: Error) => seen.push(String(e.stack), JSON.stringify(e)));
    assert.equal(seen.length, 7);
    for (const s of seen) assert.ok(!s.includes(secret), s);
  });
});

describe("the session", () => {
  test("hello names an SDK client with a session of its own, which close releases before it hangs up", async (t) => {
    const at = await daemon();
    t.after(() => at.stop());
    const phone = await connect({ bin, device: "fake:1", env: at.env });
    await phone.tap("A");
    await phone.close();
    await phone.close();
    const [hello, tap, release] = at.lines().filter((l) => l.method);
    assert.deepEqual({ ...hello!.params, session: "" }, { version: VERSION, client: "sdk", progress: false, session: "", app_scope: "" });
    assert.match(hello!.params.session, /^sdk-\d+-[0-9a-f]+$/);
    assert.deepEqual([tap!.params.session, release!.method, release!.params], [hello!.params.session, "release", { session: hello!.params.session }]);
    await new Promise((r) => setTimeout(r, 100));
    assert.ok(at.lines().some((l) => l.closed));
    await assert.rejects(phone.tap("B"), ServerError);
  });

  test("two phones of one process are two sessions", async (t) => {
    const { phone, at } = await phoneOn(t);
    const other = await connect({ bin, env: at.env });
    assert.notEqual(other.session, phone.session);
    await other.close();
  });

  test("withPhone takes its options or none, and always closes", async (t) => {
    const at = await daemon();
    t.after(() => at.stop());
    assert.equal(await withPhone({ bin, env: at.env }, async (p) => (await p.tap("A")).includes("tap")), true);
    process.env.PHONEDRIVER_SOCKET = at.env.PHONEDRIVER_SOCKET;
    try {
      await assert.rejects(withPhone(async () => {
        throw new Error("the test failed");
      }), /the test failed/);
    } finally {
      delete process.env.PHONEDRIVER_SOCKET;
    }
    assert.equal(at.lines().filter((l) => l.method === "release").length, 2);
  });

  test("the guard's environment is the agent's: ask, off, and a word that is neither", async (t) => {
    const asked = await phoneOn(t, { PHONEDRIVER_ASK: "send, delete" });
    await asked.phone.tap("A");
    assert.deepEqual(asked.at.sent().at(-1)![1].ask, ["send", "delete"]);
    const off = await phoneOn(t, { PHONEDRIVER_GUARD: "off" });
    await off.phone.tap("A");
    await off.phone.shell("id");
    assert.deepEqual([off.at.sent()[0]![1].approval, off.at.sent()[1]![1].force], ["autonomous", true]);
    const typo = await phoneOn(t, { PHONEDRIVER_ASK: "sned" });
    await assert.rejects(typo.phone.tap("A"), /PHONEDRIVER_ASK/);
    assert.deepEqual(typo.at.sent(), []);
  });

  test("the app scope goes in hello, normalized", async (t) => {
    const { at } = await phoneOn(t, { PHONEDRIVER_APP_SCOPE: " com.b, com.a ,com.b" });
    assert.equal(at.lines().find((l) => l.method)!.params.app_scope, "com.a,com.b");
  });
});

describe("the connection", () => {
  test("with no daemon listening, the binary starts one", async (t) => {
    const at = place();
    t.after(() => at.stop());
    const phone = await connect({ bin, env: at.env });
    t.after(() => phone.close());
    await phone.tap("A");
    assert.deepEqual(at.argv()[0]!.slice(0, 2), ["expect", "--session"]);
  });

  test("a missing binary with no daemon is a ServerError that says what to do", async (t) => {
    const at = place();
    t.after(() => at.stop());
    await assert.rejects(connect({ bin: "phonedriver-that-is-not-here", env: at.env }), (e: unknown) => e instanceof ServerError && /pass `bin`/.test(e.message));
  });

  test("a binary that cannot start the daemon is a ServerError with what it said", async (t) => {
    const at = place({ FAKE_NO_DAEMON: "1" });
    t.after(() => at.stop());
    await assert.rejects(connect({ bin, env: at.env }), (e: unknown) => e instanceof ServerError && /the daemon did not start/.test(e.message));
  });

  const greeted = (at: Fake) => at.lines().filter((l) => l.method === "hello").map((l) => l.params.version);

  for (const version of [VERSION, "0.2.0", "0.2.7", "0.10.0", "1.0.0"]) {
    test(`a daemon of the binary's version ${version} is joined at that version`, async (t) => {
      const { at } = await phoneOn(t, { FAKE_VERSION: version });
      assert.deepEqual(greeted(at), version === VERSION ? [VERSION] : [VERSION, version]);
    });
  }

  const tooOld = (e: unknown) =>
    e instanceof PhonedriverError && e.kind === "version_mismatch" && e.code === -32010 && /is 0\.1\.9.*needs 0\.2\.0 or newer/.test(e.reason) && /[Uu]pgrade phonedriver to 0\.2\.0/.test(e.hint ?? "");

  test("a binary older than 0.2.0 does not join its own daemon, and leaves it running", async (t) => {
    const at = await daemon({ FAKE_VERSION: "0.1.9" });
    t.after(() => at.stop());
    await assert.rejects(connect({ bin, env: at.env }), tooOld);
    assert.deepEqual([greeted(at), at.lines().filter((l) => l.method === "shutdown")], [[VERSION], []]);
  });

  test("a binary older than 0.2.0 that cannot start a daemon is a version mismatch", async (t) => {
    const at = place({ FAKE_VERSION: "0.1.9" });
    t.after(() => at.stop());
    await assert.rejects(connect({ bin, env: at.env }), tooOld);
  });

  test("a daemon older than the binary is replaced by one of the binary's version", async (t) => {
    const at = await daemon({ FAKE_VERSION: "0.1.9" });
    t.after(() => at.stop());
    const phone = await connect({ bin, env: { ...at.env, FAKE_VERSION: "0.2.0" } });
    t.after(() => phone.close());
    assert.equal(at.lines().filter((l) => l.method === "shutdown").length, 1);
  });

  for (const how of ["answers and stays", "refuses", "silent"]) {
    test(`a daemon whose shutdown ${how} is given up on, not dialed forever`, { timeout: 20_000 }, async (t) => {
      const at = await daemon({ FAKE_VERSION: "0.2.0", FAKE_WEDGED: how });
      t.after(() => at.stop());
      const started = Date.now();
      const connecting = connect({ bin, env: { ...at.env, FAKE_VERSION: "0.2.7" } });
      const hung = new Promise<never>((_, reject) => setTimeout(() => reject(new Error("still dialing after 12 s")), 12_000).unref());
      await assert.rejects(Promise.race([connecting, hung]), (e: unknown) => e instanceof ServerError && /did not stop in 3 s.*phonedriver daemon stop/.test(e.reason));
      assert.ok(Date.now() - started < 12_000);
      assert.equal(at.lines().filter((l) => l.method === "shutdown").length, 1);
    });
  }

  test("a socket error before the connection listens for it is not thrown at the process", async (t) => {
    const at = await daemon();
    t.after(() => at.stop());
    const socket = await dialSocket(at.env.PHONEDRIVER_SOCKET!);
    const closed = new Promise((resolve) => socket.once("close", resolve));
    socket.destroy(new Error("reset"));
    await closed;
  });

  test("a hello the daemon refuses is thrown as it is", async (t) => {
    const at = await daemon({ FAKE_HELLO_ERROR: "1" });
    t.after(() => at.stop());
    await assert.rejects(connect({ bin, env: at.env }), (e: unknown) => e instanceof PhonedriverError && e.kind === "scope_mismatch");
  });

  test("a call that times out is dropped, and its late answer is not the next call's", async (t) => {
    const { phone } = await phoneOn(t, {}, { callTimeoutMs: 200 });
    await assert.rejects(phone.call("slow", { ms: 300 }), (e: unknown) => e instanceof ServerError && /slow got no answer in 200 ms/.test(e.message));
    assert.match((await phone.tap("A")).text, /^ok tap/);
    await new Promise((r) => setTimeout(r, 200));
    assert.match((await phone.tap("B")).text, /"B"/);
    await assert.rejects(phone.call("hang"), /no answer/);
  });

  test("calls made together run one at a time, in order", async (t) => {
    const { phone, at } = await phoneOn(t);
    await Promise.all([phone.tap("A"), phone.tap("B"), phone.tap("C")]);
    assert.deepEqual(at.sent().map(([, p]) => p.action.target.text), ["A", "B", "C"]);
  });

  test("a call that timed out does not hold up the next: the connection is closed and a new session opens", async (t) => {
    const { phone, at } = await phoneOn(t, {}, { callTimeoutMs: 300 });
    const first = phone.session;
    await assert.rejects(phone.call("hang"), (e: unknown) => e instanceof ServerError && /no answer in 300 ms.*new session/.test(e.message));
    assert.match((await phone.tap("A")).text, /^ok tap/);
    assert.notEqual(phone.session, first);
    assert.equal(greeted(at).length, 2);
    assert.ok(at.lines().some((l) => l.closed));
  });

  test("while the daemon still runs the timed-out call, the next one waits for the device to be let go", async (t) => {
    const { phone, at } = await phoneOn(t, {}, { callTimeoutMs: 500 });
    await assert.rejects(phone.call("slow", { ms: 800 }), /no answer/);
    assert.match((await phone.tap("A")).text, /^ok tap/);
    assert.equal(at.lines().filter((l) => l.method === "act").length, 1);
    assert.ok(at.lines().some((l) => l.method === "devices"), "the devices were asked who holds them");
  });

  test("a command waits for the timed-out call to let the device go, runs once, and the wait ends with it", async (t) => {
    const { phone, at } = await phoneOn(t, {}, { callTimeoutMs: 300 });
    await assert.rejects(phone.call("slow", { ms: 900 }), /no answer/);
    assert.equal((await phone.replay("held.steps", { callTimeoutMs: 5000 })).arrived, "Cart");
    assert.equal(at.argv().filter((a) => a.at(-1) === "held.steps").length, 1);
    const asked = at.lines().filter((l) => l.method === "devices").length;
    assert.ok(asked > 0);
    await phone.tap("A");
    assert.equal(at.lines().filter((l) => l.method === "devices").length, asked, "a session that let go is not waited for again");
  });

  test("standing orders kept are set again on the session a reconnect opens, until they are cleared", async (t) => {
    const { phone, at } = await phoneOn(t, {}, { callTimeoutMs: 300 });
    const first = phone.session;
    await phone.tap("A", { expect: ["alerts:allow"], keep: true });
    await assert.rejects(phone.call("hang"), /no answer/);
    await phone.tap("B");
    const second = phone.session;
    const expects = () => at.lines().filter((l) => l.method === "expect").map((l) => [l.params.set ?? null, l.params.clear ?? null, l.params.session]);
    assert.deepEqual(expects(), [[["alerts:allow"], null, first], [["alerts:allow"], null, second]]);
    const methods = at.lines().filter((l) => l.method && l.method !== "devices" && l.params.session === second).map((l) => l.method);
    assert.deepEqual(methods.slice(0, 3), ["hello", "expect", "act"]);
    await phone.call("expect", { clear: true });
    await assert.rejects(phone.call("hang"), /no answer/);
    await phone.tap("C");
    assert.deepEqual(expects().slice(2), [[null, true, second]]);
  });

  test("a device another session holds is refused at once, not waited for", async (t) => {
    const { phone, at } = await phoneOn(t);
    await assert.rejects(phone.tap("refuse:device_busy"), (e: unknown) => e instanceof PhonedriverError && e.kind === "device_busy");
    assert.equal(at.lines().filter((l) => l.method === "act").length, 1);
  });

  test("a per-call timeout is the call's own", async (t) => {
    const { phone } = await phoneOn(t);
    await assert.rejects(phone.launch("hang:app", { callTimeoutMs: 200 }), /act got no answer in 200 ms/);
    assert.match((await phone.tap("A")).text, /^ok tap/);
  });

  test("a call in flight when the daemon goes is not sent again, and the next call reconnects", async (t) => {
    const { phone, at } = await phoneOn(t);
    await assert.rejects(phone.call("die"), ServerError);
    assert.match((await phone.tap("x")).text, /^ok tap/);
    assert.equal(at.lines().filter((l) => l.method === "die").length, 1);
    assert.equal(greeted(at).length, 2);
  });

  test("a daemon that was stopped between calls is reconnected to without an error", async (t) => {
    const { phone, at } = await phoneOn(t);
    await phone.tap("A");
    process.kill(Number(readFileSync(at.env.FAKE_PID!, "utf8")));
    await new Promise((r) => setTimeout(r, 200));
    assert.match((await phone.tap("B")).text, /"B"/);
  });

  test("a reconnect that fails does not brick the phone", async (t) => {
    const at = await daemon({ FAKE_NO_DAEMON: "1" });
    t.after(() => at.stop());
    const phone = await connect({ bin, env: at.env });
    t.after(() => phone.close());
    process.kill(Number(readFileSync(at.env.FAKE_PID!, "utf8")));
    await new Promise((r) => setTimeout(r, 200));
    await assert.rejects(phone.tap("A"), /the daemon did not start/);
    const again = await serving(at);
    t.after(() => again.kill());
    assert.match((await phone.tap("B")).text, /"B"/);
    await phone.close();
    await assert.rejects(phone.tap("C"), /closed/);
  });

  for (const [why, extra] of [["another client", { FAKE_OTHERS: "1" }], ["a daemon that does not say who else is there", { FAKE_OTHERS: "none" }], ["a live lease", { FAKE_LIVE_LEASE: "1" }]] as const) {
    test(`a daemon of another version is left running when ${why} may be using it`, async (t) => {
      const at = await daemon({ FAKE_VERSION: "0.2.0", ...extra });
      t.after(() => at.stop());
      await assert.rejects(connect({ bin, env: { ...at.env, FAKE_VERSION: "0.2.7" } }), (e: unknown) => e instanceof PhonedriverError && e.kind === "version_mismatch" && /phonedriver daemon stop/.test(e.hint ?? ""));
      assert.equal(at.lines().filter((l) => l.method === "shutdown").length, 0);
    });
  }

  test("an answer written just before the daemon goes is still delivered", async (t) => {
    const { phone } = await phoneOn(t);
    assert.equal((await phone.call("answer_then_die")).text, "ok last words");
  });
});

describe("a value held to the one an earlier check read", () => {
  const steps: Step[] = [
    { tool: "check", target: "Total", as: "before" },
    { tool: "tap", target: "Remove" },
    { tool: "check_same", target: "Total", from: "before" },
  ];

  test("goes in the one batch that read it", async (t) => {
    const { phone, at } = await phoneOn(t);
    const reply = await phone.batch(steps);
    assert.deepEqual(at.sent(), [["batch", {
      steps: [
        { kind: "check", target: { text: "Total" }, as: "before" },
        { kind: "tap", target: { text: "Remove" } },
        { kind: "check_same", target: { text: "Total" }, from: "before" },
      ],
      device: "fake:1",
    }]]);
    assert.equal((reply.data as { ok: boolean }).ok, true);
    assert.deepEqual(reply.steps.map((s) => s.summary), ["check done", "tap done", "check_same done"]);
  });

  test("is refused whole by a daemon that does not say check_same in its hello", async (t) => {
    const { phone, at } = await phoneOn(t, { FAKE_NO_CHECK_SAME: "1" });
    await assert.rejects(phone.batch(steps), (e: unknown) => e instanceof VersionMismatch && /^step 3: .*no step ran$/.test(e.reason) && /daemon stop/.test(e.hint ?? ""));
    assert.deepEqual(at.sent(), []);
  });

  test("is asked of each connection's own greeting", async (t) => {
    const at = await daemon({ FAKE_NO_CHECK_SAME: "1" });
    t.after(() => at.stop());
    const phone = await connect({ bin, device: "fake:1", env: at.env });
    t.after(() => phone.close());
    await assert.rejects(phone.batch(steps), VersionMismatch);
    assert.deepEqual(at.sent(), []);
    process.kill(Number(readFileSync(at.env.FAKE_PID!, "utf8")));
    await new Promise((r) => setTimeout(r, 200));
    if (process.platform !== "win32") rmSync(at.env.PHONEDRIVER_SOCKET!);
    delete at.env.FAKE_NO_CHECK_SAME;
    const again = await serving(at);
    t.after(() => again.kill());
    assert.equal(((await phone.batch(steps)).data as { ok: boolean }).ok, true);
    assert.deepEqual(at.sent().map(([method]) => method).filter((m) => m === "batch"), ["batch"]);
  });

  test("is refused whole when the name it reads is not one the batch bound", async (t) => {
    const { phone, at } = await phoneOn(t);
    await assert.rejects(phone.batch([steps[0]!, steps[1]!, { tool: "check_same", target: "Total", from: "total" } as Step]), (e: unknown) => e instanceof InvalidParams && e.code === -32602 && /^step 3: /.test(e.reason));
    assert.deepEqual(at.sent(), []);
  });
});

describe("what the command line does", () => {
  test("replay answers with what --json counted and timed", async (t) => {
    const { phone } = await phoneOn(t);
    const ran = await phone.replay("scene.steps");
    assert.deepEqual([ran.ok, ran.steps, ran.verified, ran.ms, ran.asserted, ran.arrived, ran.devices], [true, 3, 1, 1260, 1, "Cart", 2]);
    assert.deepEqual(ran.assertions, [{ step: 2, ok: true, summary: 'text "Done" is on the screen' }]);
    assert.deepEqual(ran.latency, [{ step: 3, as: "bob", ms: 72, withinMs: 20000 }]);
    assert.match(ran.text, /arrived at "Cart" · 3 steps on 2 devices in 1\.3 s.*\n.*Done.*\n.*72 ms of 20000 ms/);
    assert.equal((ran.data as { ms: number }).ms, 1260);
    const saved = await phone.replay("flow.steps", { save: true });
    assert.deepEqual([saved.steps, saved.path, saved.text], [2, "flow.steps", "saved 2 steps to flow.steps"]);
  });

  test("a failed assertion of a replay is the one that did not hold, with the others beside it", async (t) => {
    const { phone } = await phoneOn(t);
    await assert.rejects(phone.replay("fail6k.steps"), (e: unknown) => e instanceof AssertFailed && e.data.step === 2 && e.data.actual === "differs" && (e.data.assertions as unknown[]).length === 2);
  });

  test("fork, fork list and record have their fields, and the text and data they had", async (t) => {
    const { phone } = await phoneOn(t);
    const forked = await phone.fork({ n: 1 });
    assert.deepEqual([forked.of, forked.ofModel, forked.ms, forked.forks[0]!.id], ["android:emulator-5554", "Pixel", 83, "android:emulator-5556"]);
    assert.equal(forked.text, JSON.stringify(forked.data));
    const listed = await phone.forkList();
    assert.deepEqual([listed.forks[0]!.of, listed.forks[0]!.state, listed.forks[0]!.leasedBy], ["android:emulator-5554", "booted", null]);
    const started = await phone.record("start", { fps: 60 });
    assert.deepEqual([started.path, started.ms], ["/tmp/r.mp4", null]);
    const stopped = await phone.record("stop");
    assert.deepEqual([stopped.path, stopped.ms, stopped.frames, stopped.width, stopped.height, stopped.steps, stopped.stepsPath, stopped.bytes], ["/tmp/r.mp4", 1200, 30, 1080, 2400, 2, "/tmp/r.steps.jsonl", 5000]);
  });

  test("matrix and store shots answer with their reports, and a run that failed raises with the report", async (t) => {
    const { phone } = await phoneOn(t);
    const matrix = await phone.matrix("flow.steps", { theme: ["dark"] });
    assert.deepEqual([matrix.runs, matrix.failed, matrix.findings[0]!.kind], [2, [], "clipped"]);
    await assert.rejects(phone.matrix("red.steps"), (e: unknown) => e instanceof PhonedriverError && e.kind === "failed" && /1 of 2 runs failed.*step 2 of 3 failed/.test(e.reason) && (e.data.failed as unknown[]).length === 1);
    const shots = await phone.storeShots("flow.steps");
    assert.deepEqual([shots.shots[0]!.exact, shots.shots[0]!.size], [true, "android-phone"]);
    await assert.rejects(phone.storeShots("red.steps"), (e: unknown) => e instanceof PhonedriverError && /no shot taken/.test(e.reason));
    await assert.rejects(phone.matrix("fail4.steps"), (e: unknown) => e instanceof PhonedriverError && e.kind === "device_gone");
  });

  test("diff builds says what differs, and reads the report beside the page", async (t) => {
    const at = await daemon();
    t.after(() => at.stop());
    const phone = await connect({ bin, env: at.env, cwd: at.dir });
    t.after(() => phone.close());
    const differing = await phone.diffBuilds("flow.steps", "old.apk", "new.apk", { out: "d" });
    assert.deepEqual([differing.differs, differing.differences[0]!.what, differing.report], [true, "Save became Saved", join(at.dir, "d", "report.html")]);
    assert.match(differing.text, /1 difference/);
    const same = await phone.diffBuilds("flow.steps", "same.apk", "same2.apk");
    assert.deepEqual([same.differs, same.differences], [false, []]);
    await assert.rejects(phone.diffBuilds("fail1.steps", "a.apk", "b.apk"), PhonedriverError);
  });

  test("bug writes a page or hands back text, and dev goes down the path once", async (t) => {
    const { phone } = await phoneOn(t);
    const page = await phone.bug();
    assert.deepEqual([page.path, page.stepsPath, page.steps, page.crashes], ["bug.html", "bug.steps", 3, 1]);
    assert.match((await phone.bug({ md: true })).text, /^## Bug report/);
    const pasted = await phone.bug({ text: true });
    assert.deepEqual([pasted.text, pasted.path, pasted.stepsPath], ["bug text", null, "bug.steps"]);
    const round = await phone.dev("app.apk", "checkout", { vmService: "vm.txt" });
    assert.deepEqual([round.arrived, round.path, round.changes], [true, "checkout", ['+ text "Hi"']]);
    await assert.rejects(phone.dev("red.apk", "checkout"), (e: unknown) => e instanceof PhonedriverError && /did not arrive.*no element matches "Pay"/.test(e.reason));
  });

  test("a command that runs past the call timeout is stopped, whether the phone's or the call's own", async (t) => {
    const { phone } = await phoneOn(t, {}, { callTimeoutMs: 700 });
    const started = Date.now();
    await assert.rejects(phone.replay("sleep.steps"), (e: unknown) => e instanceof ServerError && /replay did not end in 700 ms/.test(e.reason));
    await assert.rejects(phone.replay("sleep.steps", { save: true }), /save did not end in 700 ms/);
    await assert.rejects(phone.replay("sleep.steps", { callTimeoutMs: 150 }), /replay did not end in 150 ms/);
    await assert.rejects(phone.launch("Testbed", { path: "sleep", callTimeoutMs: 150 }), /launch did not end in 150 ms/);
    await assert.rejects(phone.assertPixels("sleep.png", { callTimeoutMs: 150 }), /assert did not end in 150 ms/);
    await assert.rejects(phone.matrix("sleep.steps", { callTimeoutMs: 150 }), /matrix did not end in 150 ms/);
    assert.ok(Date.now() - started < 10_000);
    assert.match((await phone.tap("A")).text, /^ok tap/);
  });

  const dead = (pid: number) => {
    try {
      process.kill(pid, 0);
      return false;
    } catch (e) {
      return (e as NodeJS.ErrnoException).code === "ESRCH";
    }
  };

  test("a command past its time is stopped with every process it started", async (t) => {
    const { phone, at } = await phoneOn(t);
    await assert.rejects(phone.replay("orphan.steps", { callTimeoutMs: 800 }), /replay did not end in 800 ms/);
    const grandchild = Number(readFileSync(join(at.dir, "grandchild"), "utf8"));
    assert.ok(dead(grandchild), `process ${grandchild} that the command started still runs`);
    assert.match((await phone.tap("A")).text, /^ok tap/);
  });

  test("closing stops a command in flight with every process it started, then releases the session", async (t) => {
    const at = await daemon();
    t.after(() => at.stop());
    const phone = await connect({ bin, device: "fake:1", env: at.env });
    const stopped = assert.rejects(phone.replay("orphan.steps"), (e: unknown) => e instanceof ServerError && /this phone is closed/.test(e.reason));
    const file = join(at.dir, "grandchild");
    for (let i = 0; i < 500 && !existsSync(file); i++) await new Promise((r) => setTimeout(r, 10));
    await phone.close();
    await stopped;
    assert.ok(dead(Number(readFileSync(file, "utf8"))));
    assert.deepEqual(at.lines().filter((l) => l.method).map((l) => l.method), ["hello", "release"]);
  });

  test("the long commands get an hour unless the phone or the call sets a time", () => {
    for (const verb of ["replay", "matrix", "store_shots", "diff_builds", "bug", "dev"]) assert.equal(callTimeout(verb), 3_600_000);
    for (const verb of ["tap", "assert_pixels", "launch", "expect"]) assert.equal(callTimeout(verb), 300_000);
    assert.equal(callTimeout("replay", 700), 700);
  });

  test("a reply with fields missing or in the fallback shape is read, not thrown on", () => {
    const fallback = replayReply({ code: 0, stdout: '{"replay": "replayed 3 steps\\n"}', stderr: "" });
    assert.deepEqual([fallback.text, fallback.ok, fallback.steps, fallback.ms, fallback.latency], ["replayed 3 steps", true, 0, null, []]);
    const bare = new ReplayReply("", { latency: [{}] });
    assert.deepEqual(bare.latency, [{ step: null, as: null, ms: null, withinMs: null }]);
    assert.equal(replayReply({ code: 0, stdout: "{}", stderr: "" }).text, "replayed 0 steps in 0.0 s");
    const forked = new Forked("", { forks: [{ id: "a" }] });
    assert.deepEqual([forked.of, forked.ofModel, forked.ms, forked.forks], [null, null, null, [{ id: "a", model: null, os: null }]]);
    assert.deepEqual(new Forks("", { forks: [{ id: "a" }] }).forks, [{ id: "a", model: null, os: null, of: null, state: null, leasedBy: null }]);
    assert.deepEqual(new Forks("", null).forks, []);
    assert.equal(new Recording("", {}).path, null);
  });

  test("store shots that failed with no failure listed say what broke", () => {
    const stopped = (more: object, stderr = "") => {
      try {
        storeShotsReply({ code: 1, stdout: JSON.stringify({ shots: [], ...more }), stderr });
      } catch (e) {
        return (e as PhonedriverError).reason;
      }
      return "";
    };
    assert.match(stopped({ broken: ["fake:2: the device went away"] }), /fake:2: the device went away/);
    assert.match(stopped({}, "a device's run stopped\n"), /a device's run stopped/);
    assert.match(stopped({}), /see the manifest/);
  });

  test("replay, save, a launch path and a pixel assert run the binary in this session", async (t) => {
    const { phone, at } = await phoneOn(t);
    const s = phone.session;
    assert.match((await phone.replay("flow.steps", { from: 2, vars: { a: "1" }, anyBuild: true, screens: "kept", expect: ["alerts:allow"] })).text, /^arrived at "Cart"/);
    await phone.replay("flow.steps", { save: true });
    await phone.launch("Testbed", { path: "cart", vars: { n: "2" }, restart: true });
    const kept = await phone.assertPixels("home.png", { region: "0,40,80,80", tolerance: 1.5, update: true });
    assert.deepEqual([kept.text, (kept.data as { ok: boolean }).ok], ["ok kept the screen as home.png", true]);
    const tail = ["--session", s, "--device", "fake:1"];
    assert.deepEqual(at.argv(), [
      ["replay", "--from", "2", "--var", "a=1", "--any-build", "--screens", "kept", "--json", "--expect", "alerts:allow", ...tail, "--", "flow.steps"],
      ["save", "--json", ...tail, "--", "flow.steps"],
      ["launch", "--path", "cart", "--var", "n=2", "--restart", ...tail, "--", "Testbed"],
      ["assert", "pixels", "--region", "0,40,80,80", "--tolerance", "1.5", "--update", "--json", ...tail, "--", "home.png"],
    ]);
  });

  test("a call that names its own device runs the binary on that one", async (t) => {
    const { phone, at } = await phoneOn(t);
    await phone.call("replay", { file: "flow.steps", device: "fake:9" });
    await phone.call("launch", { app: "Testbed", path: "cart", device: "fake:9" });
    assert.deepEqual(at.argv().map((a) => a.slice(-4, -2)), [["--device", "fake:9"], ["--device", "fake:9"]]);
    await phone.screenshot();
    await assert.rejects(phone.call("screenshot", { compare: true, device: "fake:9" }), /needs an earlier screenshot/);
  });

  test("a file or app whose name starts with a dash is the command's value, not a flag", async (t) => {
    const { phone, at } = await phoneOn(t);
    await phone.replay("--heal.steps");
    await phone.replay("-flow.steps", { save: true });
    await phone.launch("--restart", { path: "cart" });
    await phone.assertPixels("--update.png");
    assert.deepEqual(at.argv().map((a) => a.slice(a.indexOf("--"))), [["--", "--heal.steps"], ["--", "-flow.steps"], ["--", "--restart"], ["--", "--update.png"]]);
  });

  test("a command that fails is thrown by its exit code, with what it said", async (t) => {
    const { phone } = await phoneOn(t);
    await assert.rejects(phone.replay("fail6.steps"), (e: unknown) => e instanceof AssertFailed && e.hint === "look at it" && /did not pass/.test(e.reason));
    await assert.rejects(phone.replay("fail5.steps"), NeedsApproval);
    await assert.rejects(phone.replay("fail3.steps"), NeedsUser);
    await assert.rejects(phone.replay("fail1.steps"), (e: unknown) => e instanceof PhonedriverError && e.kind === "failed");
    await assert.rejects(phone.assertPixels("fail6.png"), (e: unknown) => e instanceof AssertFailed && e.data.actual === "differs");
  });

  test("screenshot compare needs a shot, then compares the two on this machine", async (t) => {
    const { phone, at } = await phoneOn(t);
    await assert.rejects(phone.screenshot({ compare: true }), /needs an earlier screenshot/);
    const again = await phone.screenshot({ compare: true });
    assert.match(again.text, /~ "Save" → "Saved"/);
    assert.deepEqual(at.argv().at(-1)!.slice(0, 2), ["screenshot", "--compare"]);
    assert.equal(at.sent().at(-1)![0], "mask");
    assert.ok(!existsSync(at.argv().at(-1)![2]!), "the pictures are removed");
  });
});

describe("the socket's path", () => {
  for (const c of vectors.cases) {
    test(`${c.platform}: ${c.name}`, () => assert.equal(socketPath(c.env, c.platform === "unix" ? "linux" : c.platform), c.path));
  }

  test("is this platform's by default", () => {
    const env = { USERNAME: "ada", HOME: "/home/ada" };
    assert.equal(socketPath(env), socketPath(env, process.platform));
  });

  test("a lone surrogate in PHONEDRIVER_HOME folds as the replacement character the daemon reads", () => {
    assert.equal(socketPath({ PHONEDRIVER_HOME: "C:\\\ud800" }, "win32"), socketPath({ PHONEDRIVER_HOME: "C:\\\ufffd" }, "win32"));
  });
});
