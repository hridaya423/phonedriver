import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const JSON_TYPE = { string: "string", int: "integer", number: "number", bool: "boolean", "string[]": "array", map: "object", fields: "array", steps: "array" };

export function compare(verbs, tools) {
  const problems = [];
  const wrapped = new Map();
  for (const v of verbs.verbs) {
    if (!v.tool) continue;
    const tool = v.step ? "batch" : v.tool;
    const entry = wrapped.get(tool) ?? { names: new Set(), types: new Map(), required: new Set() };
    wrapped.set(tool, entry);
    if (v.step) {
      entry.names.add("steps");
      entry.required.add("steps");
      continue;
    }
    for (const k of Object.keys(v.fixed ?? {})) {
      entry.names.add(k);
      entry.required.add(k);
    }
    for (const p of v.positional) {
      const wire = p.wire ?? p.name;
      entry.names.add(wire);
      entry.types.set(wire, p.type);
      if (!p.optional) entry.required.add(wire);
    }
    for (const o of v.options.filter((o) => !o.sdk_only)) {
      entry.names.add(o.name);
      entry.types.set(o.name, o.type);
    }
  }
  const unwrapped = new Set(verbs.unwrapped_tools ?? []);
  const listed = new Map(tools.map((t) => [t.name, t]));
  for (const name of listed.keys()) {
    if (!wrapped.has(name) && !unwrapped.has(name)) problems.push(`the server lists a tool \`${name}\` that verbs.json neither wraps nor lists under unwrapped_tools`);
  }
  for (const name of [...wrapped.keys(), ...unwrapped]) {
    if (!listed.has(name)) problems.push(`verbs.json uses a tool \`${name}\` that the server does not list`);
  }
  for (const [name, tool] of listed) {
    const mine = wrapped.get(name);
    if (!mine) continue;
    const schema = tool.inputSchema ?? {};
    const skipped = new Set(verbs.not_in_sdk?.[name] ?? []);
    for (const [prop, def] of Object.entries(schema.properties ?? {})) {
      if (prop === "device" || skipped.has(prop)) continue;
      if (!mine.names.has(prop)) {
        problems.push(`\`${name}\` takes \`${prop}\` and verbs.json neither has it nor lists it under not_in_sdk`);
        continue;
      }
      const want = mine.types.get(prop);
      if (!want) continue;
      if (want.startsWith("enum:")) {
        const have = [...(def.enum ?? [])].sort().join("|");
        const need = want.slice(5).split("|").sort().join("|");
        if (have !== need) problems.push(`\`${name}.${prop}\` is ${have ? `one of ${have}` : "not an enum"} on the server and ${want} in verbs.json`);
      } else if (def.type !== undefined && def.type !== JSON_TYPE[want]) {
        problems.push(`\`${name}.${prop}\` is ${def.type} on the server and ${want} in verbs.json`);
      }
    }
    for (const req of schema.required ?? []) {
      if (!mine.required.has(req)) problems.push(`\`${name}\` requires \`${req}\` and verbs.json has it ${mine.names.has(req) ? "only as an option" : "nowhere"}`);
    }
  }
  return problems;
}

/** The tools the list leaves out, from what `more` says of them: a `name: description` line, then the schema. */
function unlisted(text) {
  const tools = [];
  let name;
  for (const line of text.split("\n")) {
    if (line.startsWith("{")) tools.push({ name, inputSchema: JSON.parse(line) });
    else name = line.slice(0, line.indexOf(":"));
  }
  return tools;
}

export async function toolsOf(bin) {
  const home = mkdtempSync(join(tmpdir(), "pd-sdk-check-"));
  const child = spawn(bin, ["mcp"], { stdio: ["pipe", "pipe", "ignore"], env: { ...process.env, PHONEDRIVER_HOME: home, PHONEDRIVER_FILES: home }, windowsHide: true });
  try {
    return await new Promise((resolve, reject) => {
      let buffer = "";
      let tools = [];
      const timer = setTimeout(() => reject(new Error(`${bin} mcp did not answer tools/list in 20 s`)), 20_000);
      child.on("error", reject);
      child.on("close", () => reject(new Error(`${bin} mcp exited before answering`)));
      child.stdout.setEncoding("utf8");
      child.stdout.on("data", (chunk) => {
        buffer += chunk;
        for (let i = buffer.indexOf("\n"); i >= 0; i = buffer.indexOf("\n")) {
          const message = JSON.parse(buffer.slice(0, i));
          buffer = buffer.slice(i + 1);
          if (message.id === 1) {
            child.stdin.write(JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" }) + "\n");
            child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id: 2, method: "tools/list" }) + "\n");
          } else if (message.id === 2) {
            tools = message.result.tools;
            child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id: 3, method: "tools/call", params: { name: "more", arguments: {} } }) + "\n");
          } else if (message.id === 3) {
            clearTimeout(timer);
            resolve([...tools, ...unlisted(message.result.content[0].text)]);
          }
        }
      });
      child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: "sdk-check", version: "0" } } }) + "\n");
    });
  } finally {
    child.kill();
    rmSync(home, { recursive: true, force: true });
  }
}
