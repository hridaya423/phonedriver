"use strict";

const test = require("node:test");
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");

const file = process.env.SKILL_UNDER_TEST || path.join(__dirname, "..", "..", "SKILL.md");
const text = fs.readFileSync(file, "utf8");

function examples() {
  const out = [];
  for (const [, span] of text.matchAll(/`([^`]*\{[^`]*)`/g)) {
    const from = span.indexOf("{");
    out.push({ span, value: span.slice(from) });
  }
  return out;
}

test("every JSON example in SKILL.md parses", () => {
  for (const { span, value } of examples()) {
    assert.doesNotThrow(() => JSON.parse(value), span);
  }
});

test("a `set` example carries the `fields` list the tool requires", () => {
  for (const { span, value } of examples()) {
    const parsed = JSON.parse(value);
    if (parsed.tool === "set" || "field" in parsed) {
      assert.ok(Array.isArray(parsed.fields), span);
    }
  }
});
