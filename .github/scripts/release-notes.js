"use strict";

const fs = require("node:fs");

// GitHub rejects a release body over 125,000 characters; leave room for the install block.
const LIMIT = 100000;

function notesFor(manifest, repo) {
  const body = manifest.announcement_github_body ?? "";
  if (Buffer.byteLength(body) <= LIMIT) return body;
  const at = body.lastIndexOf("\n## Install ");
  const install = at < 0 ? "" : body.slice(at + 1);
  const lines = body.slice(0, at < 0 ? body.length : at).split("\n").slice(1);
  const first = lines.findIndex((l) => l.startsWith("- ") || /^#{1,6}\s/.test(l));
  const intro = first < 0 ? "" : lines.slice(0, first).join("\n").trim();
  const entries = lines.filter((l) => l.startsWith("- ")).length;
  const release = manifest.releases[0];
  const version = release.app_version;
  if (!repo) {
    const github = release.hosting?.github;
    if (!github?.owner || !github.repo) throw new Error("No GitHub repository for the changelog link");
    repo = `${github.owner}/${github.repo}`;
  }
  const anchor = version.toLowerCase().replace(/[^a-z0-9_-]/g, "");
  const link = `https://github.com/${repo}/blob/${manifest.announcement_tag}/CHANGELOG.md#${anchor}`;
  const parts = ["## Release Notes"];
  if (intro && Buffer.byteLength(intro) <= LIMIT / 2) parts.push(intro);
  const count = entries ? `has ${entries.toLocaleString("en-US")} entries and ` : "";
  parts.push(`The ${version} section of the changelog ${count}is too long for this page. Read it in [CHANGELOG.md](${link}).`);
  if (install) parts.push(install);
  return parts.join("\n\n");
}

if (require.main === module) {
  const [manifestPath, out] = process.argv.slice(2);
  const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
  const notes = notesFor(manifest, process.env.GITHUB_REPOSITORY);
  fs.writeFileSync(out, notes);
  const body = manifest.announcement_github_body ?? "";
  const whole = notes === body;
  console.log(`release notes: ${Buffer.byteLength(body)} bytes from dist, ${Buffer.byteLength(notes)} bytes written (${whole ? "whole" : "short form"})`);
}

module.exports = { notesFor };
