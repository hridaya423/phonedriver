import { appendFileSync, readFileSync } from "node:fs";
import { createInterface } from "node:readline";

const errors = JSON.parse(readFileSync(new URL("../../sdk/errors.json", import.meta.url), "utf8")).errors;
const log = process.env.FAKE_LOG;
const SCREEN = ['app Testbed · keyboard hidden', '@e1 button "Sign in"', '@e2 textbox "Email"', '@e3 switch "Dark theme" off'];

const text = (t) => ({ content: [{ type: "text", text: t }] });
const refusal = (name, extra = {}) => {
  const e = errors.find((x) => x.name === name);
  const message = `${name} message`;
  const hint = `${name} hint`;
  const screen = `screen of ${name}`;
  return {
    isError: name !== "needs_approval",
    content: [{ type: "text", text: `${message}\nhint: ${hint}\nscreen now, against what you last saw:\n${screen}` }],
    _meta: { phonedriver: { code: e.code, name, message, hint, screen, data: extra } },
  };
};

function call(tool, args) {
  const forced = Object.values(args).find((v) => typeof v === "string" && v.startsWith("refuse:"));
  if (forced) return refusal(forced.slice(7));
  if (tool === "snapshot") {
    const lines = args.find ? SCREEN.filter((l) => l.toLowerCase().includes(String(args.find).toLowerCase())) : SCREEN;
    return text(lines.join("\n"));
  }
  if (tool === "batch") {
    const step = args.steps[0];
    if (step.tool === "assert") {
      if (step.text === "Receipt") return refusal("assert_failed", { kind: step.that, expected: '"Receipt" on the screen', actual: '"Cart"', waited_ms: 5000, step: 1 });
      return text(`ok 1 step\n1. asserted ${step.that}`);
    }
    if (step.tool === "check") {
      if (step.equals !== undefined && step.equals !== "€24.99") return refusal("not_as_expected", { what: step.target, shows: "€24.99", expected: step.equals });
      return text(`1. "${step.target}" = "€24.99"${step.as ? ` · ${step.as}` : ""}`);
    }
  }
  if (tool === "screenshot") {
    return { content: [{ type: "image", data: Buffer.from("not really a png").toString("base64"), mimeType: "image/png" }, { type: "text", text: "360x800 at scale 1" }] };
  }
  if (tool === "devices" && args.release) return text("released");
  const shown = { ...args };
  if (shown.secret) shown.text = "•••";
  if (shown.fields) shown.fields = shown.fields.map((f) => (f.secret ? { ...f, value: "•••" } : f));
  return text(`ok ${tool} ${JSON.stringify(shown)}`);
}

const rl = createInterface({ input: process.stdin });
rl.on("line", (line) => {
  const m = JSON.parse(line);
  if (log) appendFileSync(log, line + "\n");
  if (m.method === "initialize") {
    if (process.env.FAKE_PID) appendFileSync(process.env.FAKE_PID, `${process.pid}\n`);
    const answer = process.env.FAKE_INIT_ERROR
      ? { error: { code: -32603, message: "not today" } }
      : { result: { protocolVersion: "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "fake", version: "0" } } };
    setTimeout(() => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: m.id, ...answer }) + "\n"), Number(process.env.FAKE_START_MS ?? 0));
  } else if (m.method === "tools/call") {
    if (m.params.name === "die") process.exit(3);
    if (m.params.name === "hang") return;
    if (m.params.name === "answer_then_die") {
      process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: m.id, result: text("last words") }) + "\n", () => process.exit(3));
      return;
    }
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: m.id, result: call(m.params.name, m.params.arguments ?? {}) }) + "\n");
  }
});
if (!process.env.FAKE_INIT_ERROR) rl.on("close", () => process.exit(0));
else setInterval(() => {}, 1000);
