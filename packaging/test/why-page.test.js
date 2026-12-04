"use strict";

const test = require("node:test");
const assert = require("node:assert");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

const page = fs.readFileSync(path.join(__dirname, "..", "..", "crates", "cli", "src", "why", "page.html"), "utf8");
const marking = page.slice(page.indexOf("function unitAt("), page.indexOf("function show("));

test("a moment before the video begins says only the last 30 s of video are kept", () => {
  const glass = { dataset: {} };
  const stale = {};
  const context = {
    D: { video: { timed: true } },
    units: [{ t: 40000 }, { t: 50000 }],
    caughtUp: Infinity,
    secs: (ms) => ms / 1000 + " s",
    glass,
    $: () => stale,
  };
  vm.runInNewContext(marking + "\nmark(10000);", context);
  assert.match(stale.textContent, /before the video begins/);
  assert.match(stale.textContent, /last 30 s/);
  assert.match(stale.textContent, /30 s later/);
});
