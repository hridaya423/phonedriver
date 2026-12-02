import assert from "node:assert/strict";
import { test } from "node:test";
import { calls, mine } from "./reflexes.mjs";

const failed = (reply) => JSON.stringify({ method: "act", ok: false, reply, params: { action: { kind: "tap" } } });
const pressed = (key) =>
  JSON.stringify({ method: "act", ok: true, reply: "ok", params: { action: { kind: "press", key } } });
const hello = (client) => JSON.stringify({ method: "hello", ok: true, reply: "hello", params: { client } });

const session = (cases, obeyed) =>
  calls(
    Array.from({ length: cases }, (_, i) =>
      [failed("@e4 is under the keyboard"), pressed(i < obeyed ? "hide-keyboard" : "back")].join("\n"),
    ).join("\n"),
  );

const row = (rows) => rows.find((r) => r.name.startsWith("under-keyboard"));

test("a hint is promoted only when more than 90% of 20 or more cases obeyed it", () => {
  assert.deepEqual(row(mine([session(20, 19)])), {
    name: "under-keyboard: press hide-keyboard",
    cases: 20,
    obeyed: 19,
    last: 0,
    promoted: true,
  });
  assert.equal(row(mine([session(20, 18)])).promoted, false);
  assert.equal(row(mine([session(19, 19)])).promoted, false);
});

test("a hint with no call after it is not counted, and a broken line is skipped", () => {
  const r = row(mine([calls(`${failed("@e1 is under the keyboard")}\n{not json\n`)]));
  assert.equal(r.cases, 0);
  assert.equal(r.last, 1);
});

test("--client counts only the sessions that client opened", () => {
  const s = calls([hello("cli"), failed("@e4 is under the keyboard"), pressed("hide-keyboard")].join("\n"));
  assert.equal(row(mine([s], "mcp")).cases, 0);
  assert.equal(row(mine([s], "cli")).cases, 1);
});
