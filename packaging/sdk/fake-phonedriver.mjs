import { spawn } from "node:child_process";
import { appendFileSync, readFileSync, unlinkSync, writeFileSync } from "node:fs";
import { connect, createServer } from "node:net";
import { fileURLToPath } from "node:url";

const errors = JSON.parse(readFileSync(new URL("./errors.json", import.meta.url), "utf8")).errors;
const env = process.env;
const VERSION = env.FAKE_VERSION ?? "0.2.0";
const MASK = "•••";
const PNG = Buffer.from("not really a png").toString("base64");

const element = (n, role, label, more = {}) => ({
  ref: `e${n}`, role, label, value: null, hint: null, id: null, bounds: { x: 0, y: n * 100, w: 360, h: 60 },
  state: "ENABLED", actions: "TAP", position: null, collection: null, source: "tree", children: [], ...more,
});
const ELEMENTS = [
  element(1, "button", "Sign in"),
  element(2, "text_field", "Email", { id: "dev.app:id/email_box", value: "ada@example.com", state: "ENABLED | FOCUSED", actions: "TAP | EDIT" }),
  element(3, "switch", "Dark theme", { hint: "Look · Night", state: "ENABLED | CHECKABLE", source: "ocr" }),
];
const SCREEN = 'app Testbed · keyboard hidden\n@e1 button "Sign in"\n@e2 textbox "Email"\n@e3 switch "Dark theme" off';
const observation = (text = SCREEN, more = {}) => ({ header: {}, text, kind: "full", changed: true, settled: true, settle_ms: 40, loading: false, ...more });
const action = (summary, text = "", more = {}) => ({ ok: true, summary, settled: true, settle_ms: 40, changed: true, observation: observation(text), ...more });

function refusal(name, more = {}) {
  const found = errors.find((e) => e.name === name);
  return { error: { code: found.code ?? -32603, message: `${name} message`, data: { code_name: name, hint: `${name} hint`, screen: `screen of ${name}`, ...more } } };
}

const strings = (v) => (typeof v === "string" ? [v] : v && typeof v === "object" ? Object.values(v).flatMap(strings) : []);

function masked(v) {
  if (Array.isArray(v)) return v.map(masked);
  if (!v || typeof v !== "object") return v;
  const out = Object.fromEntries(Object.entries(v).map(([k, x]) => [k, masked(x)]));
  if (v.secret) {
    if ("text" in out) out.text = MASK;
    if ("value" in out) out.value = MASK;
    if ("command" in out) out.command = MASK;
  }
  return out;
}

function answer(method, p, client) {
  const forced = strings(p).find((s) => s.startsWith("refuse:"));
  if (forced) return refusal(forced.slice(7));
  switch (method) {
    case "snapshot": return { result: observation(SCREEN, { elements: ELEMENTS }) };
    case "act": {
      const a = p.action;
      if (a.kind === "set" && a.fields.some((f) => f.field.text === "Stuck")) {
        return { result: action("set 0 fields", "", { stopped: { step: 1, error: refusal("not_settled").error, set: { done: [], left: [] } } }) };
      }
      return { result: action(`${a.kind} ${JSON.stringify(masked(a))}`, '@e1 button "Sign in"', { verified: true }) };
    }
    case "batch": {
      const at = p.steps.findIndex((s) => s.target?.text === "Missing");
      const steps = p.steps.slice(0, at < 0 ? p.steps.length : at).map((s) => ({ summary: `${s.kind} done` }));
      const failed = at < 0 ? undefined : { step: at + 1, error: refusal("not_found").error };
      return { result: { ok: at < 0, steps, failed, settled: true, settle_ms: 1, changed: true, observation: observation("screen after") } };
    }
    case "check": {
      const label = p.target.text ?? `@${p.target.ref}`;
      if (p.equals !== undefined && p.equals !== "€24.99") return refusal("not_as_expected", { what: label, shows: "€24.99", expected: p.equals });
      return { result: action(`"${label}" = "€24.99"`, "", { reading: { label, value: label === "Heading" ? null : "€24.99" } }) };
    }
    case "assert":
      if (p.text === "Receipt") return refusal("assert_failed", { kind: p.that, expected: '"Receipt" on the screen', actual: '"Cart"', waited_ms: 5000, step: 1 });
      return { result: action(`asserted ${p.that}`) };
    case "screenshot": return { result: { path: "/tmp/shot.png", width: 360, height: 800, scale: 1, data_b64: PNG } };
    case "devices": return { result: [{ id: "android:emulator-5554", model: "Pixel", os: "Android 17", tier: "full", capabilities: {}, leased_by: "other", lease_idle_s: 4, connected: true }] };
    case "apps": return { result: [{ name: "Testbed", id: "dev.phonedriver.testbed" }] };
    case "logs": return { result: { app: "dev.phonedriver.testbed", output: "line one\nline two", omitted: 3, crash: "java.lang.Boom" } };
    case "shell": return { result: { exit: 2, output: "out\nstderr:\nbad", stdout: "out", stderr: "bad", omitted: 0, timed_out: false, ms: 7 } };
    case "perf": return { result: { measured: 4, unmeasured: 0, notable: [] } };
    case "page": return { result: { title: "Shop", url: "https://example.com", text: "Hello", omitted_lines: 0 } };
    case "notifications": return { result: { lines: ["Mail: hello"], more: 0 } };
    case "mask": return { result: { text: p.text } };
    case "resume": return client === "mcp" && p.approval !== "autonomous" ? refusal("needs_approval", { category: "resume" }) : { result: {} };
    case "fork": return { result: { forks: [{ id: "android:emulator-5556" }] } };
    default: return { result: { ok: true, summary: `did ${method}` } };
  }
}

export function serve(path) {
  let clients = 0;
  let idle;
  const server = createServer((socket) => {
    clients++;
    clearTimeout(idle);
    let client;
    socket.setEncoding("utf8");
    socket.on("error", () => {});
    socket.on("close", () => {
      if (env.FAKE_LOG) appendFileSync(env.FAKE_LOG, JSON.stringify({ closed: true }) + "\n");
      if (--clients === 0) idle = setTimeout(() => process.exit(0), Number(env.FAKE_IDLE_MS ?? 15_000));
    });
    let buffer = "";
    socket.on("data", (chunk) => {
      buffer += chunk;
      for (let i = buffer.indexOf("\n"); i >= 0; i = buffer.indexOf("\n")) {
        const line = buffer.slice(0, i);
        buffer = buffer.slice(i + 1);
        if (env.FAKE_LOG) appendFileSync(env.FAKE_LOG, line + "\n");
        const m = JSON.parse(line);
        const send = (reply) => socket.writable && socket.write(JSON.stringify({ jsonrpc: "2.0", id: m.id, ...reply }) + "\n");
        if (m.method === "hello") {
          if (env.FAKE_HELLO_ERROR) send({ error: { code: -32039, message: "not today", data: { code_name: "scope_mismatch", hint: "stop it" } } });
          else if (m.params.version !== VERSION) send({ error: { code: -32010, message: `daemon is version ${VERSION}`, data: { code_name: "version_mismatch", daemon_version: VERSION, others: Number(env.FAKE_OTHERS ?? 0) } } });
          else {
            client = m.params.client;
            send({ result: { version: VERSION, pid: process.pid } });
          }
        } else if (m.method === "shutdown") {
          if (env.FAKE_WEDGED === "silent") continue;
          if (env.FAKE_WEDGED === "refuses") send(refusal("refused"));
          else send({ result: { pid: process.pid } });
          if (!env.FAKE_WEDGED) setTimeout(() => process.exit(0), 20);
        } else if (m.method === "die") process.exit(3);
        else if (m.method === "hang") continue;
        else if (m.method === "slow") setTimeout(() => send({ result: { summary: "slow at last" } }), m.params.ms);
        else if (m.method === "answer_then_die") socket.write(JSON.stringify({ jsonrpc: "2.0", id: m.id, result: { summary: "last words" } }) + "\n", () => process.exit(3));
        else {
          socket.write(JSON.stringify({ jsonrpc: "2.0", method: "progress", params: { message: "working" } }) + "\n");
          send(answer(m.method, m.params, client));
        }
      }
    });
  });
  if (process.platform !== "win32") {
    try {
      unlinkSync(path);
    } catch {}
  }
  return new Promise((resolve) => server.listen(path, () => resolve(server)));
}

const reachable = (path) =>
  new Promise((resolve) => {
    const socket = connect(path, () => (socket.destroy(), resolve(true)));
    socket.on("error", () => resolve(false));
  });

function cli(argv) {
  if (env.FAKE_ARGV) appendFileSync(env.FAKE_ARGV, JSON.stringify(argv) + "\n");
  if (argv[0] === "screenshot" && argv[1] === "--compare") {
    process.stdout.write(`~ "Save" → "Saved" at 130,208 (${readFileSync(argv[2]).length} and ${readFileSync(argv[3]).length} bytes)\n`);
    return 0;
  }
  const failing = argv.find((a) => a.startsWith("fail"));
  if (!failing && argv.includes("--json")) {
    process.stdout.write(JSON.stringify({ assert: "pixels", ok: true, summary: "kept the screen as home.png" }) + "\n");
    return 0;
  }
  if (!failing) {
    process.stdout.write(`ok ${argv[0]} ran\n`);
    return 0;
  }
  const code = Number(failing.match(/\d+/)?.[0] ?? 1);
  if (code === 6 && argv.includes("--json")) {
    process.stdout.write(JSON.stringify({ ok: false, assertions: [{ kind: "pixels", expected: "same", actual: "differs", waited_ms: 0, step: 1, error: "3% differs" }] }) + "\n");
  }
  process.stderr.write(`error: ${failing} did not pass\nhint: look at it\n`);
  return code;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const argv = process.argv.slice(2);
  const socket = env.PHONEDRIVER_SOCKET;
  if (argv[0] === "--version") process.stdout.write(`phonedriver ${VERSION}\n`);
  else if (argv[0] === "serve") {
    if (env.FAKE_PID) writeFileSync(env.FAKE_PID, `${process.pid}`);
    await serve(socket);
  } else if (argv[0] === "expect") {
    if (env.FAKE_ARGV) appendFileSync(env.FAKE_ARGV, JSON.stringify(argv) + "\n");
    if (VERSION.startsWith("0.1.")) {
      process.stderr.write("error: unrecognized subcommand 'expect'\n");
      process.exit(2);
    }
    if (env.FAKE_NO_DAEMON) {
      process.stderr.write("error: the daemon did not start\n");
      process.exit(1);
    }
    if (!(await reachable(socket))) {
      spawn(process.execPath, [fileURLToPath(import.meta.url), "serve"], { detached: true, stdio: "ignore", env: { ...env, FAKE_IDLE_MS: "2000" } }).unref();
      while (!(await reachable(socket))) await new Promise((r) => setTimeout(r, 20));
    }
    process.stdout.write("no standing orders\n");
  } else process.exitCode = cli(argv);
}
