import assert from "node:assert/strict";
import { test } from "node:test";
import { replay } from "./screen-memory.mjs";

const screen = (title, rows) =>
  [
    "device android:emulator-5554 · sdk · Android 16 · 360x800pt · portrait",
    "app com.example (Example)",
    `@e1 heading "${title}"`,
    ...rows.map((r, i) => `@e${i + 2} button "${r}"`),
  ].join("\n");
const rows = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"];
const detail = screen("Edit", []).replace(/@e1 .*/, '@e40 textbox "Name"\n@e41 button "Save"\n@e42 button "Delete"');
const act = (text) => ({ method: "act", text });

test("a list that comes back from a detail screen is counted by its difference", () => {
  const r = replay([act(screen("List", rows)), act(detail), act(screen("List", rows))]);
  assert.equal(r.backs.length, 1);
  assert.equal(r.backs[0].calls, 2);
  assert.ok(r.after < r.before);
});

test("an explicit snapshot is never shortened", () => {
  const r = replay([act(screen("List", rows)), act(detail), { method: "snapshot", text: screen("List", rows) }]);
  assert.equal(r.backs.length, 0);
  assert.equal(r.after, r.before);
});
