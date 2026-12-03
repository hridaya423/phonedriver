import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, describe, test } from "node:test";
import { fileURLToPath } from "node:url";
import { PhonedriverError, ServerError, AssertFailed, connect, withPhone, ERROR_CLASSES, type Phone } from "../src/index.js";

const fake = fileURLToPath(new URL("../../test/fake-phonedriver.mjs", import.meta.url));
const errors: Array<{ code: number | null; name: string }> = JSON.parse(readFileSync(fileURLToPath(new URL("../../../sdk/errors.json", import.meta.url)), "utf8")).errors;
const bin = [process.execPath, fake];

describe("the verbs", () => {
  let phone: Phone;
  let dir: string;
  before(async () => {
    dir = mkdtempSync(join(tmpdir(), "pdsdk-"));
    phone = await connect({ bin, device: "android:emulator-5554", env: { FAKE_LOG: join(dir, "log") } });
  });
  after(async () => {
    await phone.close();
    rmSync(dir, { recursive: true, force: true });
  });
  const sent = () =>
    readFileSync(join(dir, "log"), "utf8").trim().split("\n").map((l) => JSON.parse(l)).filter((m) => m.method === "tools/call").map((m) => m.params);

  test("tap sends its target and options by their wire names, with the device", async () => {
    const reply = await phone.tap("Sign in", { count: 2, role: "button" });
    assert.match(reply.text, /^ok tap/);
    const last = sent().at(-1);
    assert.deepEqual(last, { name: "tap", arguments: { target: "Sign in", count: 2, role: "button", device: "android:emulator-5554" } });
  });

  test("an option with an underscore in its wire name is camel case here", async () => {
    await phone.snapshot({ maxLines: 5 });
    assert.deepEqual(sent().at(-1)?.arguments, { max_lines: 5, device: "android:emulator-5554" });
  });

  test("find returns parsed elements", async () => {
    const found = await phone.find("sign");
    assert.deepEqual(found.map((e) => [e.ref, e.role, e.label]), [["@e1", "button", "Sign in"]]);
  });

  test("back is the back key", async () => {
    await phone.back();
    assert.deepEqual(sent().at(-1)?.arguments, { key: "back", device: "android:emulator-5554" });
  });

  test("check reads a value, and raises NotAsExpected with the reading when equals differs", async () => {
    const reading = await phone.check("Total", { equals: "€24.99" });
    assert.equal(reading.value, "€24.99");
    await assert.rejects(phone.check("Total", { equals: "€1.00" }), (e: unknown) => {
      assert.ok(e instanceof PhonedriverError);
      assert.equal(e.kind, "not_as_expected");
      assert.equal(e.code, -32027);
      assert.equal(e.data.expected, "€1.00");
      return true;
    });
    assert.deepEqual((sent().at(-1)?.arguments as { steps: unknown[] }).steps, [{ tool: "check", target: "Total", equals: "€1.00" }]);
  });

  test("set takes a map or a list", async () => {
    await phone.set({ Name: "Ada" });
    assert.deepEqual((sent().at(-1)?.arguments as { fields: unknown }).fields, [{ field: "Name", value: "Ada" }]);
    await phone.set([{ field: "Pin", value: "1234", secret: true }]);
    assert.deepEqual((sent().at(-1)?.arguments as { fields: unknown }).fields, [{ field: "Pin", value: "1234", secret: true }]);
  });

  test("screenshot gives the PNG and the size line", async () => {
    const shot = await phone.screenshot({ marks: true });
    assert.equal(shot.png?.toString(), "not really a png");
    assert.equal(shot.text, "360x800 at scale 1");
  });

  const asserts: Array<[() => Promise<{ text: string }>, Record<string, unknown>]> = [
    [() => phone.assertText("Order placed", { timeoutMs: 0 }), { that: "text", text: "Order placed", timeout_ms: 0 }],
    [() => phone.assertNoText("Error"), { that: "no-text", text: "Error" }],
    [() => phone.assertValue("Total", "€24.99", { timeoutMs: 100 }), { that: "value", target: "Total", equals: "€24.99", timeout_ms: 100 }],
    [() => phone.assertScreen("Cart"), { that: "screen", text: "Cart" }],
    [() => phone.assertPixels("home.png", { region: "0,40,80,80", tolerance: 1.5, update: true }), { that: "pixels", baseline: "home.png", region: "0,40,80,80", tolerance: 1.5, update: true }],
    [() => phone.assertAudit(), { that: "audit" }],
    [() => phone.assertNetClean(), { that: "net-clean" }],
    [() => phone.assertNetSeen("/api/cart", { timeoutMs: 1000 }), { that: "net-seen", text: "/api/cart", timeout_ms: 1000 }],
  ];
  for (const [run, step] of asserts) {
    test(`assert ${step.that} is one batch step with its own time limit`, async () => {
      assert.match((await run()).text, new RegExp(`asserted ${step.that}`));
      assert.deepEqual(sent().at(-1), { name: "batch", arguments: { steps: [{ tool: "assert", ...step }], device: "android:emulator-5554" } });
    });
  }

  test("an assert that does not hold rejects with AssertFailed and what it saw", async () => {
    await assert.rejects(phone.assertText("Receipt"), (e: unknown) => {
      assert.ok(e instanceof AssertFailed);
      assert.deepEqual([e.kind, e.code], ["assert_failed", -32032]);
      const { kind, expected, actual, waited_ms } = e.data;
      assert.deepEqual({ kind, expected, actual, waited_ms }, { kind: "text", expected: '"Receipt" on the screen', actual: '"Cart"', waited_ms: 5000 });
      return true;
    });
  });

  test("calls made together run one at a time, in order", async () => {
    const before = sent().length;
    await Promise.all([phone.tap("A"), phone.tap("B"), phone.tap("C")]);
    assert.deepEqual(sent().slice(before).map((s) => s.arguments.target), ["A", "B", "C"]);
  });
});

describe("refusals", () => {
  let phone: Phone;
  before(async () => {
    phone = await connect({ bin });
  });
  after(() => phone.close());

  for (const e of errors) {
    test(`${e.name} is its own class, with code, hint and screen`, async () => {
      await assert.rejects(phone.tap(`refuse:${e.name}`), (err: unknown) => {
        assert.ok(err instanceof PhonedriverError);
        assert.ok(err instanceof ERROR_CLASSES[e.name]!);
        assert.equal(err.kind, e.name);
        assert.equal(err.code, e.code);
        assert.ok(err.hint?.startsWith(`${e.name} hint`));
        assert.equal(err.hint?.includes("pass `device` to connect()"), e.name === "ambiguous_device" || e.name === "no_device");
        assert.equal(err.screen, `screen of ${e.name}`);
        assert.match(err.message, new RegExp(`hint: ${e.name} hint`));
        return true;
      });
    });
  }
});

describe("secrets", () => {
  test("a typed secret is in no reply, no error and no log line the SDK keeps", async () => {
    const secret = "hunter2-hunter2";
    const seen: string[] = [];
    await withPhone({ bin }, async (phone) => {
      seen.push(JSON.stringify(await phone.type(secret, { into: "Password", secret: true })));
      seen.push(JSON.stringify(await phone.set([{ field: "Password", value: secret, secret: true }])));
      await phone.type(secret, { into: "refuse:secret_field", secret: true }).catch((e: Error) => seen.push(String(e.stack), JSON.stringify(e)));
    });
    for (const s of seen) assert.ok(!s.includes(secret), s);
  });
});

describe("the process", () => {
  test("a missing binary is a ServerError that says what to do", async () => {
    await assert.rejects(connect({ bin: "phonedriver-that-is-not-here" }), (e: unknown) => e instanceof ServerError && /pass `bin`/.test(e.message));
  });

  test("a start slower than callTimeoutMs connects, and only the hung call times out", async (t) => {
    const phone = await connect({ bin, callTimeoutMs: 300, env: { FAKE_START_MS: "1000" } });
    t.after(() => phone.close());
    await assert.rejects(phone.call("hang"), /tools\/call got no answer in 300 ms/);
  });

  test("a connect that fails leaves no server running", async () => {
    const dir = mkdtempSync(join(tmpdir(), "pdsdk-"));
    const pids = join(dir, "pid");
    await assert.rejects(connect({ bin, env: { FAKE_PID: pids, FAKE_INIT_ERROR: "1" } }), /not today/);
    const pid = Number(readFileSync(pids, "utf8"));
    let alive = true;
    try {
      process.kill(pid, 0);
    } catch {
      alive = false;
    }
    if (alive) process.kill(pid);
    rmSync(dir, { recursive: true, force: true });
    assert.ok(!alive, "the server of the failed connect is still running");
  });

  test("a server that exits mid call fails the call, and the next", async (t) => {
    const phone = await connect({ bin });
    t.after(() => phone.close());
    await assert.rejects(phone.call("die"), ServerError);
    await assert.rejects(phone.tap("x"), ServerError);
  });

  test("an answer written just before the server exits is still delivered", async (t) => {
    const phone = await connect({ bin });
    t.after(() => phone.close());
    assert.equal((await phone.call("answer_then_die")).text, "last words");
    await assert.rejects(phone.tap("x"), ServerError);
  });

  test("a call the server never answers fails after callTimeoutMs", async (t) => {
    const phone = await connect({ bin, callTimeoutMs: 200 });
    t.after(() => phone.close());
    await assert.rejects(phone.call("hang"), /no answer in 200 ms/);
  });
});
