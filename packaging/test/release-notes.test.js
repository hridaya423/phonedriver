"use strict";

const test = require("node:test");
const assert = require("node:assert");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawnSync } = require("node:child_process");

const repo = path.join(__dirname, "..", "..");
const script = path.join(repo, ".github", "scripts", "release-notes.js");
const workflow = fs.readFileSync(path.join(repo, ".github", "workflows", "release.yml"), "utf8");

const INSTALL = [
  "## Install phonedriver 9.9.9",
  "",
  "### Install prebuilt binaries via shell script",
  "",
  "```sh",
  "curl --proto '=https' --tlsv1.2 -LsSf https://example.test/phonedriver-installer.sh | sh",
  "```",
  "",
  "## Download phonedriver 9.9.9",
  "",
  "| File | Platform |",
  "|---|---|",
  "| a.tar.gz | Linux |",
  "",
].join("\n");

function manifest(entries, intro = "Released 1 January 2027.") {
  const bullets = Array.from({ length: entries }, (_, i) => `- **Entry ${i}** (D${i}): ${"text ".repeat(20).trim()}`);
  const body = ["## Release Notes", "", intro, "", ...bullets, "", INSTALL].join("\n");
  return {
    announcement_tag: "v9.9.9",
    announcement_title: "9.9.9",
    announcement_is_prerelease: false,
    announcement_github_body: body,
    releases: [{ app_name: "phonedriver", app_version: "9.9.9" }],
  };
}

const load = () => require(script);

test("a section under the limit is published as dist wrote it", () => {
  const m = manifest(20);
  assert.strictEqual(load().notesFor(m, "o/r"), m.announcement_github_body);
});

test("a section over GitHub's limit becomes a summary, a link to its changelog heading and dist's install block", () => {
  const m = manifest(3000);
  assert.ok(Buffer.byteLength(m.announcement_github_body) > 200000);
  const notes = load().notesFor(m, "o/r");
  assert.ok(Buffer.byteLength(notes) < 5000, `${Buffer.byteLength(notes)} bytes`);
  assert.match(notes, /^## Release Notes\n\nReleased 1 January 2027\.\n/);
  assert.match(notes, /3,000 entries/);
  assert.ok(notes.includes("https://github.com/o/r/blob/v9.9.9/CHANGELOG.md#999"));
  assert.ok(notes.endsWith(INSTALL));
  assert.ok(!/^- /m.test(notes));
});

test("a local preview takes the changelog link from dist and omits empty headings", () => {
  const m = manifest(1000, "Released today.\n\n### Fixes");
  assert.throws(() => load().notesFor(m), /repository/);
  m.releases[0].hosting = { github: { owner: "local", repo: "example" } };
  const notes = load().notesFor(m);
  assert.ok(notes.includes("https://github.com/local/example/blob/v9.9.9/CHANGELOG.md#999"));
  assert.ok(notes.includes("Released today."));
  assert.ok(!notes.includes("### Fixes"));
  assert.ok(notes.endsWith(INSTALL));
  assert.ok(load().notesFor(m, "org/repo").includes("https://github.com/org/repo/blob/"));
});

test("a long section with no entries in it still becomes a short page", () => {
  const m = manifest(0, "prose ".repeat(40000).trim());
  assert.ok(Buffer.byteLength(m.announcement_github_body) > 200000);
  const notes = load().notesFor(m, "o/r");
  assert.ok(Buffer.byteLength(notes) < 5000, `${Buffer.byteLength(notes)} bytes`);
  assert.ok(notes.includes("CHANGELOG.md#999"));
  assert.ok(notes.endsWith(INSTALL));
});

test("the script reads the manifest file and writes the notes file", (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "notes-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const m = path.join(dir, "dist-manifest.json");
  const out = path.join(dir, "notes.md");
  for (const body of [manifest(3000).announcement_github_body, null, undefined]) {
    const input = { ...manifest(1), announcement_github_body: body };
    fs.writeFileSync(m, JSON.stringify(input));
    const run = spawnSync(process.execPath, [script, m, out], { env: { ...process.env, GITHUB_REPOSITORY: "o/r" }, encoding: "utf8" });
    assert.strictEqual(run.status, 0, run.stderr);
    const notes = fs.readFileSync(out, "utf8");
    assert.strictEqual(notes, body ? load().notesFor(input, "o/r") : "");
    assert.match(run.stdout, body ? /bytes written \(short form\)/ : /0 bytes from dist, 0 bytes written \(whole\)/);
  }
});

test("the release workflow hands the notes and the plan to its steps as files, never as variables", () => {
  assert.ok(!/ANNOUNCEMENT_BODY/.test(workflow));
  assert.ok(!/^\s*PLAN:/m.test(workflow));
  assert.ok(!/\$PLAN\b/.test(workflow));
  assert.ok(/release-notes\.js/.test(workflow));
});
