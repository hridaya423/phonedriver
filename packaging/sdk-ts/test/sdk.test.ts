import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { connect as dial } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, beforeEach, describe, test, type TestContext } from "node:test";
import { fileURLToPath } from "node:url";
import {
  AssertFailed, ERROR_CLASSES, NeedsApproval, NeedsUser, NotFound, NotAsExpected, NotSettled, PhonedriverError,
  Screenshot, ServerError, connect, withPhone, socketPath, SPECS, OPTION_WIRE, type Phone, type Step,
} from "../src/index.js";
import { dial as dialSocket } from "../src/socket.js";

const fake = fileURLToPath(new URL("../../../sdk/fake-phonedriver.mjs", import.meta.url));
const shared = (name: string) => JSON.parse(readFileSync(fileURLToPath(new URL(`../../../sdk/${name}`, import.meta.url)), "utf8"));
const errors: Array<{ code: number | null; name: string }> = shared("errors.json").errors;
const wire: { device: string; cases: Array<{ verb: string; args: unknown[]; options: Record<string, unknown>; sends: Array<[string, Record<string, unknown>]> }> } = shared("wire.json");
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

async function daemon(extra: Record<string, string> = {}): Promise<Fake> {
  const at = place(extra);
  const child: ChildProcess = spawn(process.execPath, [fake, "serve"], { stdio: "ignore", env: { ...process.env, ...at.env } as NodeJS.ProcessEnv });
  for (let i = 0; i < 500; i++) {
    const up = await new Promise<boolean>((resolve) => {
      const socket = dial(at.env.PHONEDRIVER_SOCKET!, () => (socket.destroy(), resolve(true)));
      socket.on("error", () => resolve(false));
    });
    if (up) break;
    await new Promise((r) => setTimeout(r, 10));
  }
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
      const args = c.args.map((a) => (a === null ? undefined : a));
      const options = Object.fromEntries(Object.entries(c.options).map(([k, v]) => [camel(k), v]));
      const method = (phone as unknown as Record<string, (...a: unknown[]) => Promise<unknown>>)[camel(c.verb)]!;
      const spec = SPECS[c.verb]!;
      await method.apply(phone, spec.options ? [...padded(args, spec.positional), options] : args);
      const sent = at.sent().slice(mark).map(([m, p]) => [m, p.folder === process.cwd() ? { ...p, folder: "$CWD" } : p]);
      assert.deepEqual(sent, c.sends);
    });
  });

  const padded = (args: unknown[], count: number) => [...args, ...Array(Math.max(0, count - args.length)).fill(undefined)];

  test("every verb of the table has a case, but the ones the CLI does", () => {
    const covered = new Set(wire.cases.map((c) => c.verb));
    assert.deepEqual(Object.keys(SPECS).filter((v) => !covered.has(v)).sort(), ["assert_pixels", "replay"]);
    assert.equal(OPTION_WIRE.noSettle, "no_settle");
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
  test("hello names an SDK client with a session of its own, which close releases before it hangs up", async () => {
    const at = await daemon();
    const phone = await connect({ bin, device: "fake:1", env: at.env });
    await phone.tap("A");
    await phone.close();
    await phone.close();
    const [hello, tap, release] = at.lines().filter((l) => l.method);
    assert.deepEqual({ ...hello!.params, session: "" }, { version: "0.2.0", client: "sdk", progress: false, session: "", app_scope: "" });
    assert.match(hello!.params.session, /^sdk-\d+-[0-9a-f]+$/);
    assert.deepEqual([tap!.params.session, release!.method, release!.params], [hello!.params.session, "release", { session: hello!.params.session }]);
    await new Promise((r) => setTimeout(r, 100));
    assert.ok(at.lines().some((l) => l.closed));
    await assert.rejects(phone.tap("B"), ServerError);
    at.stop();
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

  for (const [version, hellos] of [["0.2.0", ["0.2.0"]], ["0.2.1", ["0.2.0", "0.2.1"]], ["0.10.0", ["0.2.0", "0.10.0"]], ["1.0.0", ["0.2.0", "1.0.0"]]] as const) {
    test(`a daemon of the binary's version ${version} is joined at that version`, async (t) => {
      const { at } = await phoneOn(t, { FAKE_VERSION: version });
      assert.deepEqual(greeted(at), hellos);
    });
  }

  const tooOld = (e: unknown) =>
    e instanceof PhonedriverError && e.kind === "version_mismatch" && e.code === -32010 && /is 0\.1\.9.*needs 0\.2\.0 or newer/.test(e.reason) && /[Uu]pgrade phonedriver to 0\.2\.0/.test(e.hint ?? "");

  test("a binary older than 0.2.0 does not join its own daemon, and leaves it running", async (t) => {
    const at = await daemon({ FAKE_VERSION: "0.1.9" });
    t.after(() => at.stop());
    await assert.rejects(connect({ bin, env: at.env }), tooOld);
    assert.deepEqual([greeted(at), at.lines().filter((l) => l.method === "shutdown")], [["0.2.0"], []]);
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
      const at = await daemon({ FAKE_VERSION: "0.2.1", FAKE_WEDGED: how });
      t.after(() => at.stop());
      const started = Date.now();
      const connecting = connect({ bin, env: { ...at.env, FAKE_VERSION: "0.2.7" } });
      const hung = new Promise<never>((_, reject) => setTimeout(() => reject(new Error("still dialing after 12 s")), 12_000).unref());
      await assert.rejects(Promise.race([connecting, hung]), (e: unknown) => e instanceof ServerError && /did not stop in 3 s.*phonedriver daemon stop/.test(e.reason));
      assert.ok(Date.now() - started < 12_000);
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

  test("a daemon that goes away fails the call, and the next", async (t) => {
    const { phone } = await phoneOn(t);
    await assert.rejects(phone.call("die"), ServerError);
    await assert.rejects(phone.tap("x"), ServerError);
  });

  test("an answer written just before the daemon goes is still delivered", async (t) => {
    const { phone } = await phoneOn(t);
    assert.equal((await phone.call("answer_then_die")).text, "ok last words");
  });
});

describe("what the command line does", () => {
  test("replay, save, a launch path and a pixel assert run the binary in this session", async (t) => {
    const { phone, at } = await phoneOn(t);
    const s = phone.session;
    assert.match((await phone.replay("flow.steps", { from: 2, vars: { a: "1" }, anyBuild: true, screens: "kept", as: { bob: "sim:x" }, expect: ["alerts:allow"] })).text, /^ok replay ran/);
    await phone.replay("flow.steps", { save: true });
    await phone.launch("Testbed", { path: "cart", vars: { n: "2" }, restart: true });
    const kept = await phone.assertPixels("home.png", { region: "0,40,80,80", tolerance: 1.5, update: true });
    assert.deepEqual([kept.text, (kept.data as { ok: boolean }).ok], ["ok kept the screen as home.png", true]);
    const tail = ["--session", s, "--device", "fake:1"];
    assert.deepEqual(at.argv(), [
      ["replay", "--from", "2", "--var", "a=1", "--any-build", "--screens", "kept", "--as", "bob=sim:x", "--expect", "alerts:allow", ...tail, "--", "flow.steps"],
      ["save", ...tail, "--", "flow.steps"],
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
  test("is the daemon's", () => {
    assert.equal(socketPath({ PHONEDRIVER_SOCKET: "/x/y.sock" }), "/x/y.sock");
    if (process.platform === "win32") {
      assert.equal(socketPath({ USERNAME: "ada" }), "\\\\.\\pipe\\phonedriver-ada");
      assert.match(socketPath({ USERNAME: "ada", PHONEDRIVER_HOME: "C:\\pd" }), /^\\\\\.\\pipe\\phonedriver-ada-[0-9a-f]+$/);
    } else {
      assert.equal(socketPath({ HOME: "/home/ada" }), "/home/ada/.phonedriver/run/daemon.sock");
      assert.equal(socketPath({ HOME: "/home/ada", XDG_RUNTIME_DIR: "/run/user/1" }), "/run/user/1/phonedriver/daemon.sock");
      assert.equal(socketPath({ HOME: "/home/ada", XDG_RUNTIME_DIR: "/run/user/1", PHONEDRIVER_HOME: "/pd" }), "/pd/run/daemon.sock");
      const long = socketPath({ USER: "ada", PHONEDRIVER_HOME: `/${"x".repeat(120)}`, TMPDIR: "/tmp/t" });
      assert.match(long, /^\/tmp\/t\/phonedriver-[0-9a-f]{16}\/daemon\.sock$/);
    }
  });
});
