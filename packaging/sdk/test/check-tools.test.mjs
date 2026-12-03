import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { compare } from "../check-tools.mjs";

const spec = JSON.parse(readFileSync(new URL("../verbs.json", import.meta.url), "utf8"));
const JSON_TYPE = { string: "string", int: "integer", number: "number", bool: "boolean", "string[]": "array", map: "object", fields: "array", steps: "array" };

function served() {
  const tools = new Map();
  const tool = (name) => {
    if (!tools.has(name)) tools.set(name, { name, inputSchema: { type: "object", properties: {}, required: [] } });
    return tools.get(name).inputSchema;
  };
  const def = (type) => (type.startsWith("enum:") ? { enum: type.slice(5).split("|") } : { type: JSON_TYPE[type] });
  for (const v of spec.verbs) {
    if (!v.tool) continue;
    const schema = tool(v.step ? "batch" : v.tool);
    if (v.step) {
      schema.properties.steps = { type: "array" };
      schema.required.push("steps");
      continue;
    }
    for (const k of Object.keys(v.fixed ?? {})) schema.properties[k] = { type: typeof v.fixed[k] === "boolean" ? "boolean" : "string" };
    for (const p of v.positional) {
      schema.properties[p.wire ?? p.name] = def(p.type);
      if (!p.optional && v.tool !== "launch") schema.required.push(p.wire ?? p.name);
    }
    for (const o of v.options) if (!o.sdk_only) schema.properties[o.name] = def(o.type);
  }
  for (const name of spec.unwrapped_tools) tool(name);
  return [...tools.values()];
}

const clone = (x) => JSON.parse(JSON.stringify(x));
const named = (tools, name) => tools.find((t) => t.name === name);

test("a server that serves what verbs.json says has no problems", () => {
  assert.deepEqual(compare(spec, served()), []);
});

test("a tool the server gained, lost or renamed is a problem", () => {
  const extra = [...served(), { name: "extra", inputSchema: { properties: {} } }];
  assert.match(compare(spec, extra).join("\n"), /lists a tool `extra`/);
  const lost = served().filter((t) => t.name !== "logs");
  assert.match(compare(spec, lost).join("\n"), /uses a tool `logs`/);
});

test("an argument the server renamed, retyped or newly requires is a problem", () => {
  const renamed = clone(served());
  const launch = named(renamed, "launch").inputSchema.properties;
  launch.restart_now = launch.restart;
  delete launch.restart;
  assert.match(compare(spec, renamed).join("\n"), /`launch` takes `restart_now`/);

  const retyped = clone(served());
  named(retyped, "tap").inputSchema.properties.long.type = "string";
  assert.match(compare(spec, retyped).join("\n"), /`tap.long` is string on the server and int/);

  const narrowed = clone(served());
  named(narrowed, "scroll").inputSchema.properties.direction.enum = ["up", "down"];
  assert.match(compare(spec, narrowed).join("\n"), /`scroll.direction`/);

  const required = clone(served());
  named(required, "tap").inputSchema.required.push("role");
  assert.match(compare(spec, required).join("\n"), /`tap` requires `role` and verbs.json has it only as an option/);
});

test("a verb that speaks to the daemon alone, and an option only the SDKs have, are not looked for on the server", () => {
  assert.ok(spec.verbs.some((v) => !v.tool && v.method === "where"));
  assert.ok(!named(served(), "where"));
  assert.ok(!("no_settle" in named(served(), "tap").inputSchema.properties));
  assert.deepEqual(compare(spec, served()), []);
});

test("an argument set aside under not_in_sdk is not a problem, one not set aside is", () => {
  const more = clone(served());
  named(more, "devices").inputSchema.properties.use = { type: "string" };
  assert.deepEqual(compare(spec, more), []);
  named(more, "devices").inputSchema.properties.fresh = { type: "boolean" };
  assert.match(compare(spec, more).join("\n"), /`devices` takes `fresh`/);
});
